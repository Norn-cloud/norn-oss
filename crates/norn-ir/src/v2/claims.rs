#![doc = " Durable resource claims and the v2 action contract that binds them."]

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::entity_v2::object::ObjectTypeName;

#[doc = " `actionVersion` of a v2 action contract."]
pub const ACTION_V2_VERSION: &str = "2";

#[doc = " The only `actionVersion` literal of an [`ActionContractV2`]."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub enum ActionVersionV2 {
    #[default]
    #[serde(rename = "2")]
    V2,
}

#[doc = " How an action uses a bound resource."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum BindingMode {
    #[doc = " Ends the claim; no later commit may use it."]
    Consume,
    #[doc = " Creates a claim."]
    Produce,
    #[doc = " Requires the claim to stay live, without ending it."]
    Pin,
}

impl BindingMode {
    #[doc = " The primary resource is the first declared binding of the first"]
    #[doc = " available mode in this order. Only that row receives the action permit."]
    pub const PRIMARY_ORDER: [Self; 3] = [Self::Consume, Self::Pin, Self::Produce];
}

#[doc = " One named resource an action binds."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceBinding {
    pub name: String,
    pub object_type: ObjectTypeName,
    pub mode: BindingMode,
    #[doc = " The input field naming the bound object's id. When absent the"]
    #[doc = " action's effect target `objectIdField` is used; a contract binding"]
    #[doc = " several resources of one effect must name it on every other binding."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_id_field: Option<String>,
}

#[doc = " The v2 claim contract of one action."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionContractV2 {
    pub action_id: String,
    pub action_version: ActionVersionV2,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<ResourceBinding>,
}

#[doc = " One claimed object."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClaimRef {
    pub object_type: ObjectTypeName,
    pub object_id: String,
}

#[doc = " The claims one commit consumes, produces and pins."]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClaimDelta {
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub consume: BTreeSet<ClaimRef>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub produce: BTreeSet<ClaimRef>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub pin: BTreeSet<ClaimRef>,
}

#[doc = " The durable state of one claim."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ClaimState {
    Live,
    Pinned,
    Consumed,
}

#[doc = " One claim and its state, as a commit reads it."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClaimView {
    pub claim: ClaimRef,
    pub state: ClaimState,
}

#[doc = " Why a commit's [`ClaimDelta`] is refused, tagged by `kind`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ClaimRefusal {
    #[doc = " The claim was already consumed."]
    AlreadyConsumed { claim: ClaimRef },
    #[doc = " The claim to consume or pin does not exist."]
    Missing { claim: ClaimRef },
    #[doc = " The claim to produce already exists."]
    AlreadyProduced { claim: ClaimRef },
    #[doc = " A pinned claim would be consumed by another commit."]
    PinnedElsewhere { claim: ClaimRef },
}

#[doc = " The argument that an obligation to consume a claim is eventually met."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum DischargeProofKind {
    #[doc = " A consuming action is reachable from every live state."]
    StructuralReachability,
    #[doc = " That action's guard is satisfiable in every such state."]
    GuardFeasible,
    #[doc = " Every path consumes within a bounded number of steps."]
    BoundedLiveness,
}
