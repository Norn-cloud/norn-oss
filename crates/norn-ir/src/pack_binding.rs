use crate::ScopeRef;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackPin {
    pub artifact_id: String,
    pub version: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackBindings {
    pub requires: BTreeMap<String, EffectContract>,
    pub offers: BTreeMap<String, EffectContract>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EffectContract {
    pub capability: String,
    pub subject_type: String,
    pub unit: String,
    pub effective_date: String,
    pub authority: String,
    pub retry_key: String,
    pub compensation: String,
}

fn instance_identity<'de, D: serde::Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    String::deserialize(input).map(|id| norn_canonical::nfc(&id))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackInstanceRef {
    #[serde(deserialize_with = "instance_identity")]
    pub instance_id: String,
    pub pack: PackPin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BindingProposal {
    pub provider: PackInstanceRef,
    pub effect: EffectContract,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingReason {
    MissingProvider,
    MissingRequirement,
    ReviewRequired,
    AmbiguousProvider,
    IncompatibleSelection,
    CyclicSelection,
    StalePin,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum BindingSource {
    Instance,
    Import(String),
    UnresolvedDependency {
        artifact_id: String,
        version: String,
    },
    Dependency {
        artifact_id: String,
        version: String,
        sha256: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BindingObligation {
    #[serde(
        deserialize_with = "instance_scope",
        serialize_with = "instance_scope_wire"
    )]
    pub scope: ScopeRef,
    pub consumer: PackInstanceRef,
    pub source: BindingSource,
    pub required: Option<EffectContract>,
    pub selected: Option<PackInstanceRef>,
    pub reason: BindingReason,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicting_fields: Vec<String>,
    pub proposals: Vec<BindingProposal>,
    pub proposal_count: u64,
}

impl PackInstance {
    #[must_use]
    pub fn reference(&self) -> PackInstanceRef {
        PackInstanceRef {
            instance_id: self.instance_id.clone(),
            pack: self.pack.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackInstance {
    #[serde(deserialize_with = "instance_identity")]
    pub instance_id: String,
    #[serde(
        deserialize_with = "instance_scope",
        serialize_with = "instance_scope_wire"
    )]
    pub scope: ScopeRef,
    pub pack: PackPin,
    pub imports: BTreeMap<String, PackInstanceRef>,
    pub instances: Vec<PackInstanceRef>,
}

fn instance_scope_wire<S: serde::Serializer>(
    scope: &ScopeRef,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    crate::ScopeRefWire(scope).serialize(serializer)
}

fn instance_scope<'de, D: serde::Deserializer<'de>>(decoder: D) -> Result<ScopeRef, D::Error> {
    let scope = BTreeMap::<String, crate::JsonValue>::deserialize(decoder)?;
    if scope.keys().any(|key| {
        !matches!(
            key.as_str(),
            "orgId" | "tenantId" | "workspaceId" | "environmentId" | "businessUnitId"
        )
    }) {
        return Err(serde::de::Error::custom("unknown instance scope dimension"));
    }
    serde_json::from_value(serde_json::to_value(scope).map_err(serde::de::Error::custom)?)
        .map_err(serde::de::Error::custom)
}
