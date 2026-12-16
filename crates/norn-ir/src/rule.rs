#![doc = " Shared JSON object, principal-input, and slice-declaration types retained"]
#![doc = " for `v2::core`, `v2::ingress`, `access`, `action`, `norn-authz`, and `norn-kernel`."]

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::JsonValue;

#[doc = " A JSON object (for example a closed JSON Schema document or extension map)."]
pub type JsonObject = BTreeMap<String, JsonValue>;

#[doc = " One declared principal input (PRINCIPAL-INPUT-1)."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrincipalInputDeclaration {
    pub name: String,
    pub kind: PrincipalInputKind,
}

#[doc = " What a [`PrincipalInputDeclaration`] reads."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PrincipalInputKind {
    HoldsRole(HoldsRoleInput),
    RoleProfile(RoleProfileInput),
    Attribute(AttributeInput),
}

#[doc = " `holdsRole { role, at }`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HoldsRoleInput {
    pub role: String,
    pub at: HoldsRoleAt,
}

#[doc = " Where a [`HoldsRoleInput`] is evaluated."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum HoldsRoleAt {
    Subject(SubjectScope),
    Scope(Vec<crate::access::ScopeDimension>),
}

#[doc = " The literal `\"resource\"` of [`HoldsRoleAt::Subject`]."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SubjectScope {
    Resource,
}

#[doc = " `roleProfile { profile }`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoleProfileInput {
    pub profile: String,
}

#[doc = " `attribute { name }`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttributeInput {
    pub name: String,
}

impl PrincipalInputKind {
    #[doc = " The catalog entry this input reads."]
    #[must_use]
    pub fn catalog_name(&self) -> &str {
        match self {
            Self::HoldsRole(input) => &input.role,
            Self::RoleProfile(input) => &input.profile,
            Self::Attribute(input) => &input.name,
        }
    }
}

#[doc = " One entry of a declared read slice."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SliceDeclaration {
    pub name: String,
    pub object_type: crate::ObjectTypeName,
    pub key: SliceKey,
    #[serde(default, skip_serializing_if = "crate::entity_v2::property::is_false")]
    pub optional: bool,
}

impl SliceDeclaration {
    #[doc = " Whether the entry loads a list ([`SliceKey::Link`] or [`SliceKey::Predicate`])."]
    #[must_use]
    pub const fn is_list(&self) -> bool {
        matches!(self.key, SliceKey::Link { .. } | SliceKey::Predicate { .. })
    }
}

pub(crate) fn parameter_scopes<'de, D: serde::Deserializer<'de>>(
    decoder: D,
) -> Result<Vec<crate::ScopeRef>, D::Error> {
    let scopes = Vec::<BTreeMap<String, JsonValue>>::deserialize(decoder)?;
    if scopes.iter().flat_map(|scope| scope.keys()).any(|key| {
        !matches!(
            key.as_str(),
            "orgId" | "tenantId" | "workspaceId" | "environmentId" | "businessUnitId"
        )
    }) {
        return Err(serde::de::Error::custom(
            "unknown parameter scope dimension",
        ));
    }
    serde_json::from_value(serde_json::to_value(scopes).map_err(serde::de::Error::custom)?)
        .map_err(serde::de::Error::custom)
}

pub(crate) fn parameter_scopes_wire<S: serde::Serializer>(
    scopes: &[crate::ScopeRef],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    scopes
        .iter()
        .map(crate::ScopeRefWire)
        .collect::<Vec<_>>()
        .serialize(serializer)
}

pub(crate) fn parameter_scopes_schema(
    generator: &mut schemars::SchemaGenerator,
) -> schemars::Schema {
    let mut scope = crate::ScopeRef::json_schema(generator);
    scope.insert("additionalProperties".into(), false.into());
    schemars::json_schema!({"type":"array", "items":scope})
}

fn deserialize_optional_u32<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u32>, D::Error> {
    crate::members::deserialize_u32(deserializer).map(Some)
}

crate::members::ir_types! {
    #[doc = " Where a [`SliceDeclaration`]'s key comes from."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub enum SliceKey {
        #[serde(rename_all = "camelCase")]
        Parameter {
            from: String,
            setting_key: String,
            effective_at: crate::PropertyId,
            #[serde(
                deserialize_with = "parameter_scopes",
                serialize_with = "parameter_scopes_wire"
            )]
            #[schemars(schema_with = "parameter_scopes_schema")]
            precedence: Vec<crate::ScopeRef>,
            opt default_from: String,
        },
        TriggerObject,
        TriggerBefore,
        TriggerAfter,
        TriggerChanges,
        Property {
            from: String,
            property: crate::PropertyId,
        },
        Link {
            from: String,
            link: String,
        },
        #[serde(rename_all = "camelCase")]
        Predicate {
            #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
            filter: BTreeMap<crate::PropertyId, String>,
            opt window: crate::AggregateWindow,
            #[serde(
                default,
                deserialize_with = "deserialize_optional_u32",
                skip_serializing_if = "Option::is_none"
            )]
            #[schemars(with = "u32", range(min = 1))]
            max_items: Option<u32>,
        },
    }
}
