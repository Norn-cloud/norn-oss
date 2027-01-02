use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::ActionContractV2;
use norn_ir::v2::core::{CoreProgram, RulePayloadV3};
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ConsumptionMode, InterfaceName, LifecycleEnding, LinkCardinality, MarkingId, ObjectTypeName,
    PropertyId, SliceDeclaration,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledV2Rule {
    pub payload: RulePayloadV3,
    pub core: CoreProgram,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainDecl {
    pub namespace: String,
    pub version: String,
    pub scope: Vec<String>,
    pub access: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PropertyContract {
    #[serde(rename(deserialize = "name"), skip_serializing_if = "Option::is_none")]
    pub named: Option<norn_ir::PropertyTypeName>,
    #[serde(skip_serializing)]
    pub currency_source: Option<norn_ir::metric::DimensionPath>,
    #[serde(skip_serializing)]
    pub additivity: norn_ir::PropertyAdditivity,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub non_blank: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personal: Option<norn_ir::PersonalText>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkFieldPath {
    pub hops: Vec<norn_ir::LinkId>,
    pub property: PropertyId,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThroughDecl {
    pub path: LinkFieldPath,
    #[serde(rename = "type")]
    pub ty: CoreType,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PropertyDecl {
    #[serde(flatten)]
    pub contract: PropertyContract,
    #[serde(rename = "type")]
    pub ty: CoreType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markings: Vec<MarkingId>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prose: bool,
    #[serde(skip)]
    pub sealed_kernel: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub create_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<LinkFieldPath>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkDecl {
    pub target: ObjectTypeName,
    pub cardinality: LinkCardinality,
    #[serde(skip)]
    pub sealed_kernel: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleDecl {
    pub states: Vec<String>,
    pub initial: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub immutable: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endings: Vec<LifecycleEnding>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DistinctFromDecl {
    pub target: String,
    pub reason: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum InheritedSingleton {
    Lifecycle,
    NamingSeries,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct InheritedMembers {
    pub(super) properties: BTreeSet<String>,
    pub(super) through: BTreeSet<String>,
    pub(super) links: BTreeSet<String>,
    pub(super) implements: BTreeSet<InterfaceName>,
    pub(super) markings: BTreeSet<MarkingId>,
    pub(super) singletons: BTreeSet<InheritedSingleton>,
    pub(super) unique_prefix: usize,
    pub(super) invariants: BTreeSet<String>,
    pub(super) owned_rows: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectDecl {
    pub name: ObjectTypeName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concept_id: Option<norn_ir::ConceptId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<norn_ir::v2::presentation::Presentation>,
    pub implements: Vec<InterfaceName>,
    #[serde(skip_serializing_if = "ConsumptionMode::is_unrestricted")]
    pub consumption: ConsumptionMode,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub immutable: bool,
    pub properties: BTreeMap<String, PropertyDecl>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub through: BTreeMap<String, ThroughDecl>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub links: BTreeMap<String, LinkDecl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<LifecycleDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markings: Vec<MarkingId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<ObjectTypeName>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub catalog: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unique: Vec<Vec<PropertyId>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invariants: Vec<RulePayloadV3>,
    pub version: String,
    pub scope: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub naming_series: Option<NamingSeriesDecl>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub owned_rows: BTreeMap<String, OwnedRowsDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub distinct_from: Vec<DistinctFromDecl>,
    #[serde(skip)]
    pub derived_aggregates: Vec<norn_ir::v2::DerivedAggregate>,
    #[serde(skip)]
    pub reversal: Option<norn_ir::v2::ReversalSpec>,
    #[serde(skip)]
    pub(super) inherited: InheritedMembers,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NamingSeriesDecl {
    pub property: PropertyId,
    pub prefix: String,
    pub pad: u8,
    pub reset: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedRowsDecl {
    pub child_type: ObjectTypeName,
    pub row_id: PropertyId,
    pub order: PropertyId,
    pub max_rows: u32,
    pub cascade: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedRowsWriteDecl {
    pub binding: String,
    pub collection: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_link: Option<String>,
    pub child_type: ObjectTypeName,
    pub input: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefusalDecl {
    pub code: String,
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub payload: BTreeMap<String, CoreType>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteDecl {
    pub binding: String,
    pub object_type: ObjectTypeName,
    pub property: PropertyId,
    pub rule: RulePayloadV3,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardDecl {
    pub refusal: String,
    pub rule: RulePayloadV3,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub payload: BTreeMap<String, RulePayloadV3>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionDecl {
    pub contract: ActionContractV2,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub input_schema: BTreeMap<String, CoreType>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slice: Vec<SliceDeclaration>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub writes: Vec<WriteDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preconditions: Vec<GuardDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refusals: Vec<String>,
    pub access: String,
    pub scope: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub system_params: BTreeMap<String, CoreType>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub link_writes: Vec<LinkWriteDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transfers: Vec<TransferDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<CommandDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timers: Vec<TimerDecl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept_receipt: Option<ReceiptDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owned_rows: Vec<OwnedRowsWriteDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub distinct_from: Vec<DistinctFromDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confidential_outcome: Vec<MarkingId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<norn_ir::v2::review::ReviewMapping>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_basis: Option<norn_ir::v2::decision::DecisionBasis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count_binding: Option<norn_ir::v2::decision::CountBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverses: Option<norn_ir::v2::ActionReversal>,
    #[serde(skip)]
    pub(super) prose: Option<PropertyId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkWriteDecl {
    pub alias: String,
    pub object_type: ObjectTypeName,
    pub link: String,
    pub target_type: ObjectTypeName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_binding: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<RulePayloadV3>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferDecl {
    pub ledger: String,
    pub from: String,
    pub to: String,
    pub property: PropertyId,
    pub amount: RulePayloadV3,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandDecl {
    pub connector: String,
    pub operation: String,
    pub doctype: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_kind: Option<String>,
}

pub type TimerDecl = norn_ir::v2::timer::ActionTimerSpec;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiptDecl {
    pub binding: String,
    pub reference_field: String,
    pub manifest_digest: String,
    pub digest_property: PropertyId,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub result_bindings: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingDecl {
    pub key: String,
    #[serde(rename = "type")]
    pub ty: CoreType,
    pub value: serde_json::Value,
    pub effective_from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_to: Option<String>,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LedgerDecl {
    pub id: String,
    pub object_type: ObjectTypeName,
    pub property: PropertyId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub negative: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub law: Option<RulePayloadV3>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessDecl {
    pub policy_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub grants: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reveal: BTreeMap<String, Vec<MarkingId>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub declassify: BTreeMap<String, Vec<MarkingId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abac: Option<AbacDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub separation_of_duties: Vec<norn_ir::access::SeparationOfDutiesDecl>,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AbacDecl {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub maker_checker: Vec<MakerCheckerDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<AbacRuleDecl>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MakerCheckerDecl {
    pub action: String,
    pub binding: String,
    pub object_type: ObjectTypeName,
    pub requester_field: PropertyId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AbacRuleDecl {
    pub roles: Vec<String>,
    pub actions: Vec<String>,
    pub resource_type: ObjectTypeName,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resource: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub principal: BTreeMap<String, PrincipalMatch>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reads: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrincipalMatch {
    pub attribute: String,
    pub op: norn_ir::access::ResourceCompareOp,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoOverlapDecl {
    pub id: String,
    pub object_type: ObjectTypeName,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub partition_by: Vec<String>,
    pub start: PropertyId,
    pub end: PropertyId,
    #[serde(rename = "type")]
    pub ty: CoreType,
    pub version: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LexiconLayer {
    #[default]
    Base,
    Industry,
    Tenant,
}

impl LexiconLayer {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Industry => "industry",
            Self::Tenant => "tenant",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LexiconDecl {
    pub id: String,
    pub title: String,
    pub version: String,
    pub layer: LexiconLayer,
    pub entries: Vec<norn_ir::LabelEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_locales: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub glossary: Vec<norn_ir::GlossaryLock>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MembershipDecl {
    pub id: String,
    pub version: String,
    pub root: norn_ir::MembershipRoot,
}

impl ObjectDecl {
    pub(super) fn link(&self, member: &str) -> Option<&LinkDecl> {
        self.links.get(member)
    }
}

pub(super) fn action_rules(action: &ActionDecl) -> Vec<&RulePayloadV3> {
    let mut out: Vec<&RulePayloadV3> = action.writes.iter().map(|write| &write.rule).collect();
    for guard in &action.preconditions {
        out.push(&guard.rule);
        out.extend(guard.payload.values());
    }
    out.extend(
        action
            .link_writes
            .iter()
            .filter_map(|link| link.rule.as_ref()),
    );
    out.extend(action.transfers.iter().map(|transfer| &transfer.amount));
    out
}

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
