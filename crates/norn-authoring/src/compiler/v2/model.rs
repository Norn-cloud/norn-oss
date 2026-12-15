//! The declarations the functional "define it once" builders lower to:
//! `Norn.domain`, `Norn.object`, `Norn.refusal` and `Norn.action`, plus the
//! [`CompiledV2Rule`] pairing of a `RuleIR` v3 payload with its structured
//! [`CoreProgram`].

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::ActionContractV2;
use norn_ir::v2::core::{CoreProgram, RulePayloadV3};
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ConsumptionMode, InterfaceName, LifecycleEnding, LinkCardinality, MarkingId, ObjectTypeName,
    PropertyId, SliceDeclaration,
};
use serde::{Deserialize, Serialize};

/// A `RuleIR` v3 payload and the structured core program its body lowers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledV2Rule {
    /// The canonical named payload.
    pub payload: RulePayloadV3,
    /// The typed A-normal-form program carried by `payload.program`.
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
    /// Optional IANA timezone for `ctx.today`, effective-dated settings and naming series.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
}

/// Declarative `SessionActor` CRDT metadata on a collaborative property.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollaborativeDecl {
    /// CRDT engine driver (`loro` default, or `yrs`).
    pub driver: String,
    /// Optional semantic checkpoint action id (e.g. `docs.checkpoint`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_action: Option<String>,
    /// Whether ephemeral RAM presence/cursors are enabled on the session room.
    pub presence: bool,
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
    /// Optional `SessionActor` CRDT binding declared with `T.collaborative(...)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collaborative: Option<CollaborativeDecl>,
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
    /// Declared ending outcomes (`LIFE-SOUND-1`), in declaration order; omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endings: Vec<LifecycleEnding>,
}

/// Auditable `STRUCT-FP-1` waiver declaring a type or action intentionally
/// distinct from `target`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DistinctFromDecl {
    /// Qualified target object type or action id.
    pub target: String,
    /// Non-empty audit rationale.
    pub reason: String,
}

/// Single-value object metadata inherited from a supertype.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum InheritedSingleton {
    /// `lifecycle` was inherited from the supertype.
    Lifecycle,
    /// `naming_series` was inherited from the supertype.
    NamingSeries,
}

/// Inherited member summary recorded during `extends` merging so `envelope.rs`
/// emits `objectType.extends` without redeclaring unchanged inherited members.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct InheritedMembers {
    /// Properties inherited unchanged from the supertype.
    pub(super) properties: BTreeSet<String>,
    /// Links inherited unchanged from the supertype.
    pub(super) links: BTreeSet<String>,
    /// Interfaces inherited from the supertype (not directly listed on the subtype).
    pub(super) implements: BTreeSet<InterfaceName>,
    /// Markings inherited from the supertype (not directly listed on the subtype).
    pub(super) markings: BTreeSet<MarkingId>,
    /// Single-value declarations (`lifecycle`, `naming_series`) inherited from the supertype.
    pub(super) singletons: BTreeSet<InheritedSingleton>,
    /// Number of leading `unique` entries inherited from the supertype.
    pub(super) unique_prefix: usize,
    /// Rebound invariant rule ids that must not be re-emitted on the subtype;
    /// the `EntityIR` `extends` edge inherits their parent's classified rules.
    pub(super) invariants: BTreeSet<String>,
    /// Owned row collection ids inherited from the supertype.
    pub(super) owned_rows: BTreeSet<String>,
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
    /// The supertype whose members were merged in at compile time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<ObjectTypeName>,
    /// Local catalog, keyed by stable resource id. Subtypes inherit schema only.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub catalog: BTreeMap<String, serde_json::Value>,
    /// Unique keys, each an ordered list of stored scalar properties.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unique: Vec<Vec<PropertyId>>,
    /// Invariants, each a boolean rule over one row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invariants: Vec<RulePayloadV3>,
    /// The domain version the type was declared at.
    pub version: String,
    /// The domain's tenant scope.
    pub scope: Vec<String>,
    /// The business-number series generating one text property of new rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub naming_series: Option<NamingSeriesDecl>,
    /// Owned child row collections, by link id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub owned_rows: BTreeMap<String, OwnedRowsDecl>,
    /// Auditable `STRUCT-FP-1` waivers declaring this type distinct from other types.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub distinct_from: Vec<DistinctFromDecl>,
    /// Unchanged inherited member tracker for `EntityIR` v2 `extends` lowering.
    #[serde(skip)]
    pub(super) inherited: InheritedMembers,
}

/// `namingSeries` of `Norn.object`: `prefix`, an optional date part, and a
/// zero-padded counter, generated into `property` inside the create commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NamingSeriesDecl {
    /// The generated text property, the type's naming key.
    pub property: PropertyId,
    /// The literal text every number starts with.
    pub prefix: String,
    /// Counter digits, zero-padded.
    pub pad: u8,
    /// When the counter restarts: `none`, `yearly` or `monthly`.
    pub reset: String,
}

/// One `ownedRows` collection of `Norn.object`: ordered child rows that live
/// and die inside the parent's write boundary, held through a many/from-one link.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedRowsDecl {
    /// The child object type.
    pub child_type: ObjectTypeName,
    /// The child's text property equal to its row key.
    pub row_id: PropertyId,
    /// The child's integer property holding dense 1-based row order.
    pub order: PropertyId,
    /// The most live rows one parent holds (at most 100).
    pub max_rows: u32,
    /// Whether deleting the parent deletes its rows.
    pub cascade: bool,
}

/// One `ownedRows` entry of `Norn.action`: the rows of `binding.collection`
/// are replaced by the list in input field `input`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedRowsWriteDecl {
    /// The parent binding.
    pub binding: String,
    /// The owned collection of the parent's type.
    pub collection: String,
    /// The child object type.
    pub child_type: ObjectTypeName,
    /// The input field carrying the rows, in order.
    pub input: String,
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
    /// Optional IANA timezone inherited from `Norn.domain` for `__norn_today` and settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    /// Reserved runtime parameters (`__norn_*`) the programs read; never caller input.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub system_params: BTreeMap<String, CoreType>,
    /// Links `decide` re-points, one per written link.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub link_writes: Vec<LinkWriteDecl>,
    /// Ledger transfers between two bound objects.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transfers: Vec<TransferDecl>,
    /// Outbound commands enqueued atomically with the commit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<CommandDecl>,
    /// Follow-up actions scheduled after the commit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timers: Vec<TimerDecl>,
    /// The host-authenticated Function receipt the action accepts, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept_receipt: Option<ReceiptDecl>,
    /// Owned row collections the call replaces from list inputs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owned_rows: Vec<OwnedRowsWriteDecl>,
    /// Auditable `STRUCT-FP-1` waivers declaring this action distinct from other actions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub distinct_from: Vec<DistinctFromDecl>,
    /// Markings protecting a confidential atomic commit-versus-refusal outcome; empty means public.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confidential_outcome: Vec<MarkingId>,
}

/// One link `decide` re-points: to another binding, or to the id a rule computes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkWriteDecl {
    /// The binding whose link is written.
    pub alias: String,
    /// The binding's object type.
    pub object_type: ObjectTypeName,
    /// The written link.
    pub link: String,
    /// The link's target type.
    pub target_type: ObjectTypeName,
    /// The binding the link now points at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_binding: Option<String>,
    /// The rule computing the target id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<RulePayloadV3>,
}

/// One conserved move of `amount` between two bindings of a ledger's object type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferDecl {
    /// The ledger id.
    pub ledger: String,
    /// The debited binding.
    pub from: String,
    /// The credited binding.
    pub to: String,
    /// The balance property both sides move.
    pub property: PropertyId,
    /// The amount rule; its output is the balance type.
    pub amount: RulePayloadV3,
}

/// One outbound command; `name` and `fields` are `input.<field>` or `ids.<binding>` references.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandDecl {
    /// The connector performing the command.
    pub connector: String,
    /// `create`, `submit`, `update` or `cancel`.
    pub operation: String,
    /// The source document type.
    pub doctype: String,
    /// The source document name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Source fields and the call members they carry.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, String>,
    /// Optional `SessionActor` plane (`connector` or `stream`) for long-lived socket delivery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_kind: Option<String>,
}

/// One follow-up action scheduled `after` an ISO 8601 duration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimerDecl {
    /// The timer id, unique within the action.
    pub id: String,
    /// The ISO 8601 duration after the commit.
    pub after: String,
    /// The action the timer fires.
    pub action: String,
}

/// A host-authenticated Function receipt written onto one binding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiptDecl {
    /// The binding receiving the receipt.
    pub binding: String,
    /// The input field naming the receipt digest.
    pub reference_field: String,
    /// The admitted Function manifest digest.
    pub manifest_digest: String,
    /// The text property receiving the checked digest.
    pub digest_property: PropertyId,
    /// Written property to accepted result member.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub result_bindings: BTreeMap<String, String>,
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
    /// The markings each role may declassify in audited action rules without reveal read clearance.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub declassify: BTreeMap<String, Vec<MarkingId>>,
    /// Resource-attribute rules and maker-checker separations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abac: Option<AbacDecl>,
    /// Typed separation-of-duties declarations (independence, prior approval, emergency stop).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub separation_of_duties: Vec<norn_ir::access::SeparationOfDutiesDecl>,
    /// The domain version the policy was declared at.
    pub version: String,
}

/// `abac` of `Norn.access`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AbacDecl {
    /// Actions whose runner must differ from the recorded requester.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub maker_checker: Vec<MakerCheckerDecl>,
    /// Extra permits conditioned on resource attributes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<AbacRuleDecl>,
}

/// The runner of `action` must not be the principal recorded in `requester_field`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MakerCheckerDecl {
    /// The checked action.
    pub action: String,
    /// The action's primary binding.
    pub binding: String,
    /// The binding's object type.
    pub object_type: ObjectTypeName,
    /// The text property holding the requester's subject id.
    pub requester_field: PropertyId,
}

/// `roles` may run `actions` on a resource whose attributes equal `resource`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AbacRuleDecl {
    /// The permitted roles.
    pub roles: Vec<String>,
    /// The permitted action ids, sharing one primary object type.
    pub actions: Vec<String>,
    /// The resource type the rule governs.
    pub resource_type: ObjectTypeName,
    /// Property to required literal value.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resource: BTreeMap<String, String>,
}

/// `Norn.noOverlap`: no two rows of one partition hold overlapping `[start, end)` intervals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoOverlapDecl {
    /// `namespace.id`.
    pub id: String,
    /// The constrained object type.
    pub object_type: ObjectTypeName,
    /// Properties or links whose equal values share one partition.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub partition_by: Vec<String>,
    /// The inclusive start property.
    pub start: PropertyId,
    /// The exclusive end property.
    pub end: PropertyId,
    /// The `date` or `instant` type of both bounds.
    #[serde(rename = "type")]
    pub ty: CoreType,
    /// The domain version the law was declared at.
    pub version: String,
}

/// Layer precedence of a V2 lexicon catalog (`base < industry < tenant`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LexiconLayer {
    /// Core or foundation pack labels (lowest precedence).
    #[default]
    Base,
    /// Industry vertical overlay labels.
    Industry,
    /// Tenant or workspace overlay labels (highest precedence).
    Tenant,
}

impl LexiconLayer {
    /// Wire name of this lexicon layer.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Industry => "industry",
            Self::Tenant => "tenant",
        }
    }
}

/// `Norn.lexicon`: a layered localized label catalog (`LEXICON-1`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LexiconDecl {
    /// Qualified catalog id (`namespace.id`, without trailing `.labels`).
    pub id: String,
    /// Human-readable title for the envelope name.
    pub title: String,
    /// Semantic version (`MAJOR.MINOR.PATCH`).
    pub version: String,
    /// Layer precedence (`base`, `industry`, or `tenant`).
    pub layer: LexiconLayer,
    /// Localized label entries (`LabelTarget` -> `LabelEntry`).
    pub entries: Vec<norn_ir::LabelEntry>,
    /// Required BCP 47 locale tags checked for coverage.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_locales: Vec<String>,
    /// Locked glossary terms enforced across translations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub glossary: Vec<norn_ir::GlossaryLock>,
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
    out.extend(
        action
            .link_writes
            .iter()
            .filter_map(|link| link.rule.as_ref()),
    );
    out.extend(action.transfers.iter().map(|transfer| &transfer.amount));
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
