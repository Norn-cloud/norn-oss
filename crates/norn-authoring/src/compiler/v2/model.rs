//! The declarations the functional "define it once" builders lower to:
//! `Norn.domain`, `Norn.object`, `Norn.refusal` and `Norn.action`, plus the
//! [`CompiledV2Rule`] pairing of a `RuleIR` v3 payload with its structured
//! [`CoreProgram`].

use std::collections::BTreeMap;

use norn_ir::v2::claims::ActionContractV2;
use norn_ir::v2::core::{CoreProgram, RulePayloadV3};
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ConsumptionMode, InterfaceName, LinkCardinality, MarkingId, ObjectTypeName, PropertyId,
    SliceDeclaration,
};
use serde::Serialize;

/// A `RuleIR` v3 payload and the structured core program its body lowers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledV2Rule {
    /// The canonical named payload.
    pub payload: RulePayloadV3,
    /// The typed A-normal-form program of `payload.body`.
    pub core: CoreProgram,
}

/// `Norn.domain`: defaults every object, refusal and action of a namespace inherits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainDecl {
    /// The namespace qualifying every name declared against this domain.
    pub namespace: String,
    /// The domain's semantic version.
    pub version: String,
    /// Tenant scope dimensions every commit of the domain is bound to.
    pub scope: Vec<String>,
    /// The access policy actions bind to unless they name their own.
    pub access: String,
}

/// One stored property of an object type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PropertyDecl {
    /// The refined core type of the stored value.
    #[serde(rename = "type")]
    pub ty: CoreType,
    /// Markings declared inline with `marking(...)`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markings: Vec<MarkingId>,
}

/// One link of an object type, declared with `T.link(target, cardinality)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkDecl {
    /// The linked object type.
    pub target: ObjectTypeName,
    /// Multiplicity on both ends and whether the link is required.
    pub cardinality: LinkCardinality,
}

/// The lifecycle an object's `status` property moves through.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleDecl {
    /// Every state, in declaration order.
    pub states: Vec<String>,
    /// The state a new object starts in.
    pub initial: String,
}

/// `Norn.object`: an object type anchored to at least one L1/L2 interface.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectDecl {
    /// `namespace.Type`.
    pub name: ObjectTypeName,
    /// The L1/L2 interfaces the type implements; never empty.
    pub implements: Vec<InterfaceName>,
    /// How instances may be consumed by actions.
    #[serde(skip_serializing_if = "ConsumptionMode::is_unrestricted")]
    pub consumption: ConsumptionMode,
    /// Stored properties, including the lifecycle `status`.
    pub properties: BTreeMap<String, PropertyDecl>,
    /// Links to other object types.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub links: BTreeMap<String, LinkDecl>,
    /// The lifecycle behind the `status` property, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<LifecycleDecl>,
    /// Markings on every row of the type.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markings: Vec<MarkingId>,
    /// Invariants, each a boolean rule over one row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invariants: Vec<RulePayloadV3>,
    /// The domain version the type was declared at.
    pub version: String,
    /// The domain's tenant scope.
    pub scope: Vec<String>,
}

/// `Norn.refusal`: a structured `norn/refusal@2` refusal an action may raise.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefusalDecl {
    /// `namespace.code`.
    pub code: String,
    /// The `norn/refusal@2` category telling the caller what to do.
    pub category: String,
    /// Typed operands the refusal carries.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub payload: BTreeMap<String, CoreType>,
}

/// One property an action writes and the rule computing the written value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteDecl {
    /// The written binding.
    pub binding: String,
    /// The binding's object type.
    pub object_type: ObjectTypeName,
    /// The written property.
    pub property: PropertyId,
    /// The value rule; its output is the property's declared type.
    pub rule: RulePayloadV3,
}

/// One `Norn.refuseIf` precondition: the refusal, its condition and payload rules.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardDecl {
    /// The refusal code raised when the condition holds.
    pub refusal: String,
    /// The boolean condition rule.
    pub rule: RulePayloadV3,
    /// One rule per payload operand.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub payload: BTreeMap<String, RulePayloadV3>,
}

/// `Norn.action`: the claim contract and everything derived from its `decide` lambda.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionDecl {
    /// The v2 claim contract (`consumes`, `pins`, `produces`).
    pub contract: ActionContractV2,
    /// Input fields, derived from `ctx.input.*` uses and their write targets.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub input_schema: BTreeMap<String, CoreType>,
    /// Bounded object reads derived from `ctx.<binding>.*` paths.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slice: Vec<SliceDeclaration>,
    /// Derived writes, one per written property.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub writes: Vec<WriteDecl>,
    /// Refusal preconditions, in source order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preconditions: Vec<GuardDecl>,
    /// Every refusal code the action may raise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refusals: Vec<String>,
    /// The access policy the action is bound to.
    pub access: String,
    /// The domain's tenant scope.
    pub scope: Vec<String>,
}

/// `Norn.setting`: one reviewed, effective-dated parameter of a domain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingDecl {
    /// `namespace.key`.
    pub key: String,
    /// The refined core type of the value.
    #[serde(rename = "type")]
    pub ty: CoreType,
    /// The value: an exact decimal or integer string, a boolean, or a string.
    pub value: serde_json::Value,
    /// The RFC 3339 instant the value takes effect.
    pub effective_from: String,
    /// The RFC 3339 instant the value stops applying, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_to: Option<String>,
    /// The domain version the setting was declared at.
    pub version: String,
}

/// `Norn.ledger`: a conserved Ring-0 quantity held in one numeric property.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LedgerDecl {
    /// `namespace.id`.
    pub id: String,
    /// The object type holding the balance.
    pub object_type: ObjectTypeName,
    /// The balance property.
    pub property: PropertyId,
    /// The unit the quantity is counted in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Whether the balance may go below zero.
    pub negative: bool,
    /// The derived non-negativity law, unless `negative`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub law: Option<RulePayloadV3>,
}

/// `Norn.access`: who may run a domain's actions and reveal its markings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessDecl {
    /// `namespace.id`; actions bind to it through `access`.
    pub policy_id: String,
    /// Roles allowed to run every action bound to this policy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
    /// Additional action ids each role may run.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub grants: BTreeMap<String, Vec<String>>,
    /// The markings each role may reveal.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reveal: BTreeMap<String, Vec<MarkingId>>,
    /// The domain version the policy was declared at.
    pub version: String,
}

impl ObjectDecl {
    /// The link or link-typed property `member`, if any.
    pub(super) fn link(&self, member: &str) -> Option<&LinkDecl> {
        self.links.get(member)
    }
}

/// Every payload of `action` paired with its rule id.
pub(super) fn action_rules(action: &ActionDecl) -> Vec<&RulePayloadV3> {
    let mut out: Vec<&RulePayloadV3> = action.writes.iter().map(|write| &write.rule).collect();
    for guard in &action.preconditions {
        out.push(&guard.rule);
        out.extend(guard.payload.values());
    }
    out
}

/// The multiplicity spelled by a `T.link` cardinality name.
pub(super) fn cardinality(name: &str) -> Option<LinkCardinality> {
    use norn_ir::Multiplicity::{Many, One};
    let (to, required) = match name {
        "one" => (One, true),
        "optional" => (One, false),
        "many" => (Many, false),
        "oneOrMore" => (Many, true),
        _ => return None,
    };
    Some(LinkCardinality {
        to,
        from: Many,
        required,
    })
}
