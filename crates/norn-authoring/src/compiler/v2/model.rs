#![doc = " The declarations the functional \"define it once\" builders lower to:"]
#![doc = " `Norn.domain`, `Norn.object`, `Norn.refusal` and `Norn.action`, plus the"]
#![doc = " [`CompiledV2Rule`] pairing of a `RuleIR` v3 payload with its structured"]
#![doc = " [`CoreProgram`]."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::ActionContractV2;
use norn_ir::v2::core::{CoreProgram, RulePayloadV3};
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ConsumptionMode, InterfaceName, LifecycleEnding, LinkCardinality, MarkingId, ObjectTypeName,
    PropertyId, SliceDeclaration,
};
use serde::{Deserialize, Serialize};

#[doc = " A `RuleIR` v3 payload and the structured core program its body lowers to."]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledV2Rule {
    #[doc = " The canonical named payload."]
    pub payload: RulePayloadV3,
    #[doc = " The typed A-normal-form program carried by `payload.program`."]
    pub core: CoreProgram,
}

#[doc = " `Norn.domain`: defaults every object, refusal and action of a namespace inherits."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainDecl {
    #[doc = " The namespace qualifying every name declared against this domain."]
    pub namespace: String,
    #[doc = " The domain's semantic version."]
    pub version: String,
    #[doc = " Tenant scope dimensions every commit of the domain is bound to."]
    pub scope: Vec<String>,
    #[doc = " The access policy actions bind to unless they name their own."]
    pub access: String,
    #[doc = " Optional IANA timezone for `ctx.today`, effective-dated settings and naming series."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
}

#[doc = " Declarative `SessionActor` CRDT metadata on a collaborative property."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollaborativeDecl {
    #[doc = " CRDT engine driver (`loro` default, or `yrs`)."]
    pub driver: String,
    #[doc = " Optional semantic checkpoint action id (e.g. `docs.checkpoint`)."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_action: Option<String>,
    #[doc = " Whether ephemeral RAM presence/cursors are enabled on the session room."]
    pub presence: bool,
}

#[doc = " One stored property of an object type."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PropertyDecl {
    #[doc = " The refined core type of the stored value."]
    #[serde(rename = "type")]
    pub ty: CoreType,
    #[doc = " Markings declared inline with `marking(...)`."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markings: Vec<MarkingId>,
    #[doc = " Optional `SessionActor` CRDT binding declared with `T.collaborative(...)`."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collaborative: Option<CollaborativeDecl>,
}

#[doc = " One link of an object type, declared with `T.link(target, cardinality)`."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkDecl {
    #[doc = " The linked object type."]
    pub target: ObjectTypeName,
    #[doc = " Multiplicity on both ends and whether the link is required."]
    pub cardinality: LinkCardinality,
}

#[doc = " The lifecycle an object's `status` property moves through."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleDecl {
    #[doc = " Every state, in declaration order."]
    pub states: Vec<String>,
    #[doc = " The state a new object starts in."]
    pub initial: String,
    #[doc = " Declared ending outcomes (`LIFE-SOUND-1`), in declaration order; omitted when empty."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endings: Vec<LifecycleEnding>,
}

#[doc = " Auditable `STRUCT-FP-1` waiver declaring a type or action intentionally"]
#[doc = " distinct from `target`."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DistinctFromDecl {
    #[doc = " Qualified target object type or action id."]
    pub target: String,
    #[doc = " Non-empty audit rationale."]
    pub reason: String,
}

#[doc = " Single-value object metadata inherited from a supertype."]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum InheritedSingleton {
    #[doc = " `lifecycle` was inherited from the supertype."]
    Lifecycle,
    #[doc = " `naming_series` was inherited from the supertype."]
    NamingSeries,
}

#[doc = " Inherited member summary recorded during `extends` merging so `envelope.rs`"]
#[doc = " emits `objectType.extends` without redeclaring unchanged inherited members."]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct InheritedMembers {
    #[doc = " Properties inherited unchanged from the supertype."]
    pub(super) properties: BTreeSet<String>,
    #[doc = " Links inherited unchanged from the supertype."]
    pub(super) links: BTreeSet<String>,
    #[doc = " Interfaces inherited from the supertype (not directly listed on the subtype)."]
    pub(super) implements: BTreeSet<InterfaceName>,
    #[doc = " Markings inherited from the supertype (not directly listed on the subtype)."]
    pub(super) markings: BTreeSet<MarkingId>,
    #[doc = " Single-value declarations (`lifecycle`, `naming_series`) inherited from the supertype."]
    pub(super) singletons: BTreeSet<InheritedSingleton>,
    #[doc = " Number of leading `unique` entries inherited from the supertype."]
    pub(super) unique_prefix: usize,
    #[doc = " Rebound invariant rule ids that must not be re-emitted on the subtype;"]
    #[doc = " the `EntityIR` `extends` edge inherits their parent's classified rules."]
    pub(super) invariants: BTreeSet<String>,
    #[doc = " Owned row collection ids inherited from the supertype."]
    pub(super) owned_rows: BTreeSet<String>,
}

#[doc = " `Norn.object`: an object type anchored to at least one L1/L2 interface."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectDecl {
    #[doc = " `namespace.Type`."]
    pub name: ObjectTypeName,
    #[doc = " The L1/L2 interfaces the type implements; never empty."]
    pub implements: Vec<InterfaceName>,
    #[doc = " How instances may be consumed by actions."]
    #[serde(skip_serializing_if = "ConsumptionMode::is_unrestricted")]
    pub consumption: ConsumptionMode,
    #[doc = " Stored properties, including the lifecycle `status`."]
    pub properties: BTreeMap<String, PropertyDecl>,
    #[doc = " Links to other object types."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub links: BTreeMap<String, LinkDecl>,
    #[doc = " The lifecycle behind the `status` property, if any."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<LifecycleDecl>,
    #[doc = " Markings on every row of the type."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markings: Vec<MarkingId>,
    #[doc = " The supertype whose members were merged in at compile time."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<ObjectTypeName>,
    #[doc = " Local catalog, keyed by stable resource id. Subtypes inherit schema only."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub catalog: BTreeMap<String, serde_json::Value>,
    #[doc = " Unique keys, each an ordered list of stored scalar properties."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unique: Vec<Vec<PropertyId>>,
    #[doc = " Invariants, each a boolean rule over one row."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invariants: Vec<RulePayloadV3>,
    #[doc = " The domain version the type was declared at."]
    pub version: String,
    #[doc = " The domain's tenant scope."]
    pub scope: Vec<String>,
    #[doc = " The business-number series generating one text property of new rows."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub naming_series: Option<NamingSeriesDecl>,
    #[doc = " Owned child row collections, by link id."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub owned_rows: BTreeMap<String, OwnedRowsDecl>,
    #[doc = " Auditable `STRUCT-FP-1` waivers declaring this type distinct from other types."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub distinct_from: Vec<DistinctFromDecl>,
    #[doc = " Unchanged inherited member tracker for `EntityIR` v2 `extends` lowering."]
    #[serde(skip)]
    pub(super) inherited: InheritedMembers,
}

#[doc = " `namingSeries` of `Norn.object`: `prefix`, an optional date part, and a"]
#[doc = " zero-padded counter, generated into `property` inside the create commit."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NamingSeriesDecl {
    #[doc = " The generated text property, the type's naming key."]
    pub property: PropertyId,
    #[doc = " The literal text every number starts with."]
    pub prefix: String,
    #[doc = " Counter digits, zero-padded."]
    pub pad: u8,
    #[doc = " When the counter restarts: `none`, `yearly` or `monthly`."]
    pub reset: String,
}

#[doc = " One `ownedRows` collection of `Norn.object`: ordered child rows that live"]
#[doc = " and die inside the parent's write boundary, held through a many/from-one link."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedRowsDecl {
    #[doc = " The child object type."]
    pub child_type: ObjectTypeName,
    #[doc = " The child's text property equal to its row key."]
    pub row_id: PropertyId,
    #[doc = " The child's integer property holding dense 1-based row order."]
    pub order: PropertyId,
    #[doc = " The most live rows one parent holds (at most 100)."]
    pub max_rows: u32,
    #[doc = " Whether deleting the parent deletes its rows."]
    pub cascade: bool,
}

#[doc = " One `ownedRows` entry of `Norn.action`: the rows of `binding.collection`"]
#[doc = " are replaced by the list in input field `input`."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedRowsWriteDecl {
    #[doc = " The parent binding."]
    pub binding: String,
    #[doc = " The owned collection of the parent's type."]
    pub collection: String,
    #[doc = " The child object type."]
    pub child_type: ObjectTypeName,
    #[doc = " The input field carrying the rows, in order."]
    pub input: String,
}

#[doc = " `Norn.refusal`: a structured `norn/refusal@2` refusal an action may raise."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefusalDecl {
    #[doc = " `namespace.code`."]
    pub code: String,
    #[doc = " The `norn/refusal@2` category telling the caller what to do."]
    pub category: String,
    #[doc = " Typed operands the refusal carries."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub payload: BTreeMap<String, CoreType>,
}

#[doc = " One property an action writes and the rule computing the written value."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteDecl {
    #[doc = " The written binding."]
    pub binding: String,
    #[doc = " The binding's object type."]
    pub object_type: ObjectTypeName,
    #[doc = " The written property."]
    pub property: PropertyId,
    #[doc = " The value rule; its output is the property's declared type."]
    pub rule: RulePayloadV3,
}

#[doc = " One `Norn.refuseIf` precondition: the refusal, its condition and payload rules."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardDecl {
    #[doc = " The refusal code raised when the condition holds."]
    pub refusal: String,
    #[doc = " The boolean condition rule."]
    pub rule: RulePayloadV3,
    #[doc = " One rule per payload operand."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub payload: BTreeMap<String, RulePayloadV3>,
}

#[doc = " `Norn.action`: the claim contract and everything derived from its `decide` lambda."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionDecl {
    #[doc = " The v2 claim contract (`consumes`, `pins`, `produces`)."]
    pub contract: ActionContractV2,
    #[doc = " Input fields, derived from `ctx.input.*` uses and their write targets."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub input_schema: BTreeMap<String, CoreType>,
    #[doc = " Bounded object reads derived from `ctx.<binding>.*` paths."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slice: Vec<SliceDeclaration>,
    #[doc = " Derived writes, one per written property."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub writes: Vec<WriteDecl>,
    #[doc = " Refusal preconditions, in source order."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preconditions: Vec<GuardDecl>,
    #[doc = " Every refusal code the action may raise."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refusals: Vec<String>,
    #[doc = " The access policy the action is bound to."]
    pub access: String,
    #[doc = " The domain's tenant scope."]
    pub scope: Vec<String>,
    #[doc = " Optional IANA timezone inherited from `Norn.domain` for `__norn_today` and settings."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[doc = " Reserved runtime parameters (`__norn_*`) the programs read; never caller input."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub system_params: BTreeMap<String, CoreType>,
    #[doc = " Links `decide` re-points, one per written link."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub link_writes: Vec<LinkWriteDecl>,
    #[doc = " Ledger transfers between two bound objects."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transfers: Vec<TransferDecl>,
    #[doc = " Outbound commands enqueued atomically with the commit."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<CommandDecl>,
    #[doc = " Follow-up actions scheduled after the commit."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timers: Vec<TimerDecl>,
    #[doc = " The host-authenticated Function receipt the action accepts, if any."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept_receipt: Option<ReceiptDecl>,
    #[doc = " Owned row collections the call replaces from list inputs."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owned_rows: Vec<OwnedRowsWriteDecl>,
    #[doc = " Auditable `STRUCT-FP-1` waivers declaring this action distinct from other actions."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub distinct_from: Vec<DistinctFromDecl>,
    #[doc = " Markings protecting a confidential atomic commit-versus-refusal outcome; empty means public."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confidential_outcome: Vec<MarkingId>,
}

#[doc = " One link `decide` re-points: to another binding, or to the id a rule computes."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkWriteDecl {
    #[doc = " The binding whose link is written."]
    pub alias: String,
    #[doc = " The binding's object type."]
    pub object_type: ObjectTypeName,
    #[doc = " The written link."]
    pub link: String,
    #[doc = " The link's target type."]
    pub target_type: ObjectTypeName,
    #[doc = " The binding the link now points at."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_binding: Option<String>,
    #[doc = " The rule computing the target id."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<RulePayloadV3>,
}

#[doc = " One conserved move of `amount` between two bindings of a ledger's object type."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferDecl {
    #[doc = " The ledger id."]
    pub ledger: String,
    #[doc = " The debited binding."]
    pub from: String,
    #[doc = " The credited binding."]
    pub to: String,
    #[doc = " The balance property both sides move."]
    pub property: PropertyId,
    #[doc = " The amount rule; its output is the balance type."]
    pub amount: RulePayloadV3,
}

#[doc = " One outbound command; `name` and `fields` are `input.<field>` or `ids.<binding>` references."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandDecl {
    #[doc = " The connector performing the command."]
    pub connector: String,
    #[doc = " `create`, `submit`, `update` or `cancel`."]
    pub operation: String,
    #[doc = " The source document type."]
    pub doctype: String,
    #[doc = " The source document name."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[doc = " Source fields and the call members they carry."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, String>,
    #[doc = " Optional `SessionActor` plane (`connector` or `stream`) for long-lived socket delivery."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_kind: Option<String>,
}

#[doc = " One follow-up action scheduled either `after` an ISO 8601 duration or `at` a"]
#[doc = " typed deadline derived from a bound record."]
pub type TimerDecl = norn_ir::v2::timer::ActionTimerSpec;

#[doc = " A host-authenticated Function receipt written onto one binding."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiptDecl {
    #[doc = " The binding receiving the receipt."]
    pub binding: String,
    #[doc = " The input field naming the receipt digest."]
    pub reference_field: String,
    #[doc = " The admitted Function manifest digest."]
    pub manifest_digest: String,
    #[doc = " The text property receiving the checked digest."]
    pub digest_property: PropertyId,
    #[doc = " Written property to accepted result member."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub result_bindings: BTreeMap<String, String>,
}

#[doc = " `Norn.setting`: one reviewed, effective-dated parameter of a domain."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingDecl {
    #[doc = " `namespace.key`."]
    pub key: String,
    #[doc = " The refined core type of the value."]
    #[serde(rename = "type")]
    pub ty: CoreType,
    #[doc = " The value: an exact decimal or integer string, a boolean, or a string."]
    pub value: serde_json::Value,
    #[doc = " The RFC 3339 instant the value takes effect."]
    pub effective_from: String,
    #[doc = " The RFC 3339 instant the value stops applying, if any."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_to: Option<String>,
    #[doc = " The domain version the setting was declared at."]
    pub version: String,
}

#[doc = " `Norn.ledger`: a conserved Ring-0 quantity held in one numeric property."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LedgerDecl {
    #[doc = " `namespace.id`."]
    pub id: String,
    #[doc = " The object type holding the balance."]
    pub object_type: ObjectTypeName,
    #[doc = " The balance property."]
    pub property: PropertyId,
    #[doc = " The unit the quantity is counted in."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[doc = " Whether the balance may go below zero."]
    pub negative: bool,
    #[doc = " The derived non-negativity law, unless `negative`."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub law: Option<RulePayloadV3>,
}

#[doc = " `Norn.access`: who may run a domain's actions and reveal its markings."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessDecl {
    #[doc = " `namespace.id`; actions bind to it through `access`."]
    pub policy_id: String,
    #[doc = " Roles allowed to run every action bound to this policy."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
    #[doc = " Additional action ids each role may run."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub grants: BTreeMap<String, Vec<String>>,
    #[doc = " The markings each role may reveal."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reveal: BTreeMap<String, Vec<MarkingId>>,
    #[doc = " The markings each role may declassify in audited action rules without reveal read clearance."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub declassify: BTreeMap<String, Vec<MarkingId>>,
    #[doc = " Resource-attribute rules and maker-checker separations."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abac: Option<AbacDecl>,
    #[doc = " Typed separation-of-duties declarations (independence, prior approval, emergency stop)."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub separation_of_duties: Vec<norn_ir::access::SeparationOfDutiesDecl>,
    #[doc = " The domain version the policy was declared at."]
    pub version: String,
}

#[doc = " `abac` of `Norn.access`."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AbacDecl {
    #[doc = " Actions whose runner must differ from the recorded requester."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub maker_checker: Vec<MakerCheckerDecl>,
    #[doc = " Extra permits conditioned on resource attributes."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<AbacRuleDecl>,
}

#[doc = " The runner of `action` must not be the principal recorded in `requester_field`."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MakerCheckerDecl {
    #[doc = " The checked action."]
    pub action: String,
    #[doc = " The action's primary binding."]
    pub binding: String,
    #[doc = " The binding's object type."]
    pub object_type: ObjectTypeName,
    #[doc = " The text property holding the requester's subject id."]
    pub requester_field: PropertyId,
}

#[doc = " `roles` may run `actions` on a resource whose attributes equal `resource`."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AbacRuleDecl {
    #[doc = " The permitted roles."]
    pub roles: Vec<String>,
    #[doc = " The permitted action ids, sharing one primary object type."]
    pub actions: Vec<String>,
    #[doc = " The resource type the rule governs."]
    pub resource_type: ObjectTypeName,
    #[doc = " Property to required literal value."]
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resource: BTreeMap<String, String>,
}

#[doc = " `Norn.noOverlap`: no two rows of one partition hold overlapping `[start, end)` intervals."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoOverlapDecl {
    #[doc = " `namespace.id`."]
    pub id: String,
    #[doc = " The constrained object type."]
    pub object_type: ObjectTypeName,
    #[doc = " Properties or links whose equal values share one partition."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub partition_by: Vec<String>,
    #[doc = " The inclusive start property."]
    pub start: PropertyId,
    #[doc = " The exclusive end property."]
    pub end: PropertyId,
    #[doc = " The `date` or `instant` type of both bounds."]
    #[serde(rename = "type")]
    pub ty: CoreType,
    #[doc = " The domain version the law was declared at."]
    pub version: String,
}

#[doc = " Layer precedence of a V2 lexicon catalog (`base < industry < tenant`)."]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LexiconLayer {
    #[doc = " Core or foundation pack labels (lowest precedence)."]
    #[default]
    Base,
    #[doc = " Industry vertical overlay labels."]
    Industry,
    #[doc = " Tenant or workspace overlay labels (highest precedence)."]
    Tenant,
}

impl LexiconLayer {
    #[doc = " Wire name of this lexicon layer."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Industry => "industry",
            Self::Tenant => "tenant",
        }
    }
}

#[doc = " `Norn.lexicon`: a layered localized label catalog (`LEXICON-1`)."]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LexiconDecl {
    #[doc = " Qualified catalog id (`namespace.id`, without trailing `.labels`)."]
    pub id: String,
    #[doc = " Human-readable title for the envelope name."]
    pub title: String,
    #[doc = " Semantic version (`MAJOR.MINOR.PATCH`)."]
    pub version: String,
    #[doc = " Layer precedence (`base`, `industry`, or `tenant`)."]
    pub layer: LexiconLayer,
    #[doc = " Localized label entries (`LabelTarget` -> `LabelEntry`)."]
    pub entries: Vec<norn_ir::LabelEntry>,
    #[doc = " Required BCP 47 locale tags checked for coverage."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_locales: Vec<String>,
    #[doc = " Locked glossary terms enforced across translations."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub glossary: Vec<norn_ir::GlossaryLock>,
}

impl ObjectDecl {
    #[doc = " The link or link-typed property `member`, if any."]
    pub(super) fn link(&self, member: &str) -> Option<&LinkDecl> {
        self.links.get(member)
    }
}

#[doc = " Every payload of `action` paired with its rule id."]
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

#[doc = " The multiplicity spelled by a `T.link` cardinality name."]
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
