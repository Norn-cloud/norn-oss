//! Typed ActionIR root and its MCP tool shape.
//!
//! Canonical ActionIR is an MCP-compatible tool (name, title, description,
//! closed input/output schemas) plus Norn fields: scope, typed boolean
//! preconditions, the whitelisted effect program, idempotency, ledger
//! category, compensation, access, and the declared write set (rulings
//! 2026-08-27 §2 and 2026-09-25 §16). MCP is a projection of this root
//! ([`McpTool`]); canonical IR is never reconstructed from an MCP tool.
//!
//! The envelope's [`crate::ActionPayload`] stays the lenient wire root (unknown
//! or malformed members become `norn-checker` diagnostics); the checker decodes
//! its members into these types.

mod unscaled;
pub use unscaled::decimal_to_unscaled_core;

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::members::{IrVersion01, present_non_null};
use crate::rule::JsonObject;
use crate::v2::core::{CoreProgram, Op, ReadPath};
use crate::v2::idx::Idx;
use crate::v2::ty::CoreType;
use crate::{ActionAggregateInput, ActionEffectProgram, SliceDeclaration};

pub use crate::v2::ingress::{ActionSpec, ActionSpecError, V2_EXTENSION_SLOT, V2ActionEnvelope};

/// Typed payload of an `action` artifact.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionRoot {
    /// Stable action id; the projected MCP tool `name`.
    pub action_id: String,
    /// Human-readable display name; the MCP tool `title`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Model-facing description; the MCP tool `description`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Scope dimensions the caller must supply (fail closed).
    pub scope_required: Vec<String>,
    /// Whether repeating the action with the same input has no further effect.
    pub idempotent: bool,
    /// Whether the action appends a ledger event.
    #[schemars(with = "bool")]
    pub ledgered: ActionLedgerEffect,
    /// Ledger category of the event the action appends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger_category: Option<String>,
    /// Closed action input schema, using the shared `number` + `nornType`
    /// Decimal refinement with scale 0..=18. Transports carry these leaves as
    /// exact JSON strings; the kernel decodes them before authorization or effects.
    pub input_schema: JsonObject,
    /// Closed JSON Schema of the action output.
    pub output_schema: JsonObject,
    /// Boolean Core program preconditions over the input and the declared
    /// slice; all must hold before the action's effects are prepared.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preconditions: Vec<CoreProgram>,
    /// Bounded object reads used by preconditions, resolved in the action's
    /// commit against the versions they read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slice: Vec<SliceDeclaration>,
    /// Bounded exact folds over stored objects, read by preconditions
    /// by name and resolved in the action's commit against the matched set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aggregates: Vec<ActionAggregateInput>,
    /// Ordered input derivations applied before validation and writing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derive: Vec<ActionInputDerivation>,
    /// Outbound commands enqueued atomically with this action call.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<ActionCommand>,
    /// TXN-RULE-1: one pinned synchronous, facts-only RuleIR writer in the
    /// action's atomic closure. Hosts without this execution profile refuse.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "ActionRuleRef")]
    pub synchronous_rule: Option<ActionRuleRef>,
    /// The whitelisted effect program; the closed [`ActionEffectProgram`]
    /// enum is the effect whitelist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect_program: Option<ActionEffectProgram>,
    /// One bounded quantity operation committed with the business effect.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "ActionQuantityEffect")]
    pub quantity_effect: Option<ActionQuantityEffect>,
    /// Typed links to captured or proposed objects in the same checked commit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub create_links: Vec<ActionCreateLink>,
    /// Declared write set: every entity kind the action may change and
    /// how. The checker verifies effect targets are a subset.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub writes: Vec<ActionWrite>,
    /// Compensating action for reversal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compensation: Option<ActionCompensation>,
    /// Access definition that authorizes the action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<AccessRef>,
    /// Authorization policy for internal slice and aggregate reads declared on this action.
    #[serde(default, skip_serializing_if = "SliceReadPolicy::is_default")]
    pub slice_read_policy: SliceReadPolicy,
    /// ACTOR-INDEPENDENT-1: protected actor properties of the effect target
    /// (for example a server-stamped creator) whose recorded principal must
    /// differ from the verified principal executing this action. The kernel
    /// compares the committed target values at commit; admission refuses a
    /// property that a caller could write (one that is not protected).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub independent_of: Vec<crate::PropertyId>,
    /// Closed UI-facing effect declarations that are not derivable from the
    /// action's local write set or outbound commands.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "ActionUiEffects")]
    pub ui_effects: Option<ActionUiEffects>,
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "ActionInterval")]
    pub interval: Option<ActionInterval>,
    /// Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "JsonObject")]
    pub extensions: Option<JsonObject>,
}

/// Authorization policy for internal slice and aggregate reads declared on an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SliceReadPolicy {
    /// Internal slice/aggregate reads are authorized by the action's own
    /// pre-storage execution authority rather than separate `norn.read` or
    /// `norn.read.slice` grants.
    #[default]
    ActionGoverned,
    /// Internal slice/aggregate reads require explicit `norn.read` or
    /// `norn.read.slice` grants on the read object type.
    ExplicitGrant,
}

impl SliceReadPolicy {
    /// Whether this policy is the default (`ActionGoverned`).
    #[must_use]
    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde skip_serializing_if passes &T"
    )]
    pub const fn is_default(&self) -> bool {
        matches!(self, Self::ActionGoverned)
    }
}

/// Whether an action appends a ledger event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(from = "bool", into = "bool")]
pub enum ActionLedgerEffect {
    #[default]
    NoEvent,
    AppendEvent,
}

impl ActionLedgerEffect {
    /// Whether this declaration enables the effect.
    #[must_use]
    pub const fn appends_event(self) -> bool {
        matches!(self, Self::AppendEvent)
    }
}

impl From<bool> for ActionLedgerEffect {
    fn from(enabled: bool) -> Self {
        if enabled {
            Self::AppendEvent
        } else {
            Self::NoEvent
        }
    }
}

impl From<ActionLedgerEffect> for bool {
    fn from(value: ActionLedgerEffect) -> Self {
        value.appends_event()
    }
}

/// One deterministic Core derivation of an action input field.
///
/// Derivations run in list order. Every target must be a declared
/// `inputSchema` property; repeated targets are permitted and let a later
/// derivation refine an earlier result. When `input_required` is false, the
/// caller may omit the target before derivation. The derivation must still
/// produce a value accepted by the final input schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionInputDerivation {
    /// The input field written by this derivation.
    pub field: String,
    /// Core program evaluated against the input, including prior derivations.
    pub expression: CoreProgram,
    /// Whether the caller must supply the target field before derivation.
    /// Defaults to `true` and is omitted from the canonical representation.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub input_required: bool,
}

/// Closed reference to the admitted synchronous writer of an action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionRuleRef {
    /// Exact RuleIR artifact identity.
    pub artifact_id: String,
    /// Exact artifact version; no latest-version resolution.
    pub version: String,
}

impl<'de> Deserialize<'de> for ActionRuleRef {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Pin {
            artifact_id: String,
            version: String,
        }
        let pin: Pin = crate::members::deserialize_object(deserializer)?;
        Ok(Self {
            artifact_id: pin.artifact_id,
            version: pin.version,
        })
    }
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

/// ACTOR-STAMP-1: canonical diagnostic name of the server principal stamp
/// (`self.actor.subjectId`).
pub const ACTOR_SUBJECT_STAMP: &str = "actor.subjectId";

/// ACTION-CLOCK-1: canonical diagnostic name of the UTC ISO-8601 commit
/// timestamp stamp (`self.clock.nowIso`, `call.turn.now`).
pub const CLOCK_NOW_ISO_STAMP: &str = "clock.nowIso";

/// ACTION-CLOCK-1: canonical diagnostic name of the epoch-millisecond commit
/// instant stamp (`self.clock.nowMillis`, `call.turn.now`).
pub const CLOCK_NOW_MILLIS_STAMP: &str = "clock.nowMillis";

fn is_root_field_stamp(
    program: &CoreProgram,
    expected_root: &str,
    expected_field: &str,
    valid_leaf_ty: fn(&CoreType) -> bool,
) -> bool {
    if !program.params.is_empty() || !program.tables.is_empty() {
        return false;
    }
    let [root, leaf] = program.body.lets.as_slice() else {
        return false;
    };
    if root.id.raw() != 0 || leaf.id.raw() != 1 || program.body.result != leaf.id {
        return false;
    }
    let CoreType::Record { members } = &root.ty else {
        return false;
    };
    if members.get(expected_field) != Some(&leaf.ty) || !valid_leaf_ty(&leaf.ty) {
        return false;
    }
    matches!(
        (&root.op, &leaf.op),
        (
            Op::Read {
                path: ReadPath {
                    alias,
                    hops,
                    property,
                },
            },
            Op::Field { record, field },
        ) if alias == "self"
            && hops.is_empty()
            && property.as_str() == expected_root
            && *record == root.id
            && field == expected_field
    )
}

/// Whether `program` is the exact canonical typed Core stamp for
/// [`ACTOR_SUBJECT_STAMP`] (`self.actor.subjectId` with no parameters, match
/// tables, hops, extra bindings, or fallback logic).
#[must_use]
pub fn is_actor_subject_stamp(program: &CoreProgram) -> bool {
    is_root_field_stamp(program, "actor", "subjectId", |ty| {
        matches!(ty, CoreType::Text { .. })
    })
}

/// Whether `program` is the exact canonical typed Core stamp for
/// [`CLOCK_NOW_ISO_STAMP`] (`self.clock.nowIso`).
#[must_use]
pub fn is_clock_now_iso_stamp(program: &CoreProgram) -> bool {
    is_root_field_stamp(program, "clock", "nowIso", |ty| {
        matches!(ty, CoreType::Text { .. } | CoreType::Instant)
    })
}

/// Whether `program` is the exact canonical typed Core stamp for
/// [`CLOCK_NOW_MILLIS_STAMP`] (`self.clock.nowMillis`).
#[must_use]
pub fn is_clock_now_millis_stamp(program: &CoreProgram) -> bool {
    is_root_field_stamp(program, "clock", "nowMillis", |ty| {
        matches!(ty, CoreType::Int(_))
    })
}

/// Whether `program` is an exact canonical typed Core commit clock stamp
/// ([`CLOCK_NOW_ISO_STAMP`] or [`CLOCK_NOW_MILLIS_STAMP`]).
#[must_use]
pub fn is_clock_stamp(program: &CoreProgram) -> bool {
    is_clock_now_iso_stamp(program) || is_clock_now_millis_stamp(program)
}

impl ActionRoot {
    /// Whether this action's declared slice, aggregates, effect target, or
    /// `createLinks` reference `object_type`.
    #[must_use]
    pub fn declares_slice_type(&self, object_type: &crate::ObjectTypeName) -> bool {
        self.slice
            .iter()
            .any(|entry| entry.object_type == *object_type)
            || self
                .aggregates
                .iter()
                .any(|aggregate| aggregate.object_type == *object_type)
            || self
                .effect_program
                .as_ref()
                .is_some_and(|effect| effect.target().object_kind == object_type.as_str())
            || self.create_links.iter().any(|link| {
                link.target_type == object_type.as_str()
                    || link
                        .source
                        .as_ref()
                        .is_some_and(|source| source.object_type == object_type.as_str())
            })
    }

    /// ACTOR-STAMP-1: input fields whose only derivation is the server stamp
    /// of the verified principal ([`ACTOR_SUBJECT_STAMP`], never
    /// caller-supplied). These are the only fields a governed create may
    /// write into a protected creator property. A field that any other
    /// derivation also targets is not a stamp, because that derivation could
    /// replace the principal's id.
    #[must_use]
    pub fn actor_stamped_fields(&self) -> BTreeSet<String> {
        self.derive
            .iter()
            .filter(|step| !step.input_required && is_actor_subject_stamp(&step.expression))
            .filter(|step| {
                self.derive
                    .iter()
                    .filter(|other| other.field == step.field)
                    .count()
                    == 1
            })
            .map(|step| step.field.clone())
            .collect()
    }

    /// ACTION-CLOCK-1: input fields whose sole derivation is a server commit
    /// clock stamp ([`CLOCK_NOW_ISO_STAMP`] or [`CLOCK_NOW_MILLIS_STAMP`],
    /// never caller-supplied).
    #[must_use]
    pub fn clock_stamped_fields(&self) -> BTreeSet<String> {
        self.derive
            .iter()
            .filter(|step| !step.input_required && is_clock_stamp(&step.expression))
            .filter(|step| {
                self.derive
                    .iter()
                    .filter(|other| other.field == step.field)
                    .count()
                    == 1
            })
            .map(|step| step.field.clone())
            .collect()
    }

    /// The closed effects a UI must handle for this action.
    ///
    /// Effects with trustworthy sources in the action definition are derived:
    /// outbound commands are external and asynchronous and may have an unknown
    /// outcome, idempotency follows the action's declared flag, and deleted
    /// writes are destructive. Other effects come from the optional, versioned
    /// UI effect declaration.
    #[must_use]
    pub fn effective_ui_effects(&self) -> BTreeSet<ActionUiEffect> {
        let mut effects = BTreeSet::new();
        if !self.commands.is_empty() {
            effects.insert(ActionUiEffect::External);
            effects.insert(ActionUiEffect::Async);
            effects.insert(ActionUiEffect::Error {
                code: "OutcomeUnknown".to_owned(),
            });
        }
        if self.idempotent {
            effects.insert(ActionUiEffect::Idempotent);
        }
        if self
            .writes
            .iter()
            .any(|write| write.change == WriteChange::Deleted)
        {
            effects.insert(ActionUiEffect::Destructive);
        }
        if let Some(declared) = &self.ui_effects {
            if declared.irreversible.is_irreversible() {
                effects.insert(ActionUiEffect::Irreversible);
            }
            if declared.destructive {
                effects.insert(ActionUiEffect::Destructive);
            }
            effects.extend(
                declared
                    .money
                    .iter()
                    .cloned()
                    .map(|currency_ref| ActionUiEffect::Money { currency_ref }),
            );
            effects.extend(
                declared
                    .error_codes
                    .iter()
                    .cloned()
                    .map(|code| ActionUiEffect::Error { code }),
            );
            effects.extend(
                declared
                    .result_codes
                    .iter()
                    .cloned()
                    .map(|code| ActionUiEffect::Result { code }),
            );
        }
        effects
    }
}

/// Versioned, closed declarations for UI-facing effects that cannot be
/// inferred from an action's commands, write set, or idempotency flag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionUiEffects {
    /// Version of the closed UI effect declaration vocabulary.
    pub effects_version: IrVersion01,
    /// Whether the action has an effect that cannot be reversed.
    #[serde(default, skip_serializing_if = "EffectReversibility::is_disabled")]
    #[schemars(with = "bool")]
    pub irreversible: EffectReversibility,
    /// Whether the action may destroy existing business data.
    #[serde(default, skip_serializing_if = "is_false")]
    pub destructive: bool,
    /// Currency identities used by monetary effects.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub money: Vec<String>,
    /// Declared error codes that callers must handle.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub error_codes: Vec<String>,
    /// Declared result codes that callers must handle.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub result_codes: Vec<String>,
}

/// Whether a declared UI effect can be reversed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(from = "bool", into = "bool")]
pub enum EffectReversibility {
    #[default]
    Reversible,
    Irreversible,
}

impl EffectReversibility {
    /// Whether this declaration enables the effect.
    #[must_use]
    pub const fn is_irreversible(self) -> bool {
        matches!(self, Self::Irreversible)
    }

    const fn is_disabled(&self) -> bool {
        !self.is_irreversible()
    }
}

impl From<bool> for EffectReversibility {
    fn from(enabled: bool) -> Self {
        if enabled {
            Self::Irreversible
        } else {
            Self::Reversible
        }
    }
}

impl From<EffectReversibility> for bool {
    fn from(value: EffectReversibility) -> Self {
        value.is_irreversible()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionInterval {
    pub start: ActionIntervalBound,
    pub end: ActionIntervalBound,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionIntervalBound {
    pub input: String,
    pub property: crate::PropertyId,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// One element of the closed effect vocabulary consumed by UI laws and MCP
/// projection.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ActionUiEffect {
    /// The action dispatches work to an external system.
    External,
    /// The action has an effect that cannot be reversed.
    Irreversible,
    /// The action may destroy existing business data.
    Destructive,
    /// The action handles a monetary amount in this currency.
    Money {
        /// Exact identity of the currency used by the monetary effect.
        currency_ref: String,
    },
    /// The action completes asynchronously.
    Async,
    /// Repeating the action with the same input has no further effect.
    Idempotent,
    /// The action can fail with this declared error code.
    Error {
        /// Exact identity of the error code.
        code: String,
    },
    /// The action can complete with this declared result code.
    Result {
        /// Exact identity of the result code.
        code: String,
    },
}

/// One declarative outbound command produced by an action call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionCommand {
    /// The source system connector to perform this command against.
    pub connector: String,
    /// The closed operation to perform.
    pub operation: ActionCommandOperation,
    /// The source document type, for example `Sales Order`.
    pub doctype: String,
    /// Core program yielding the source document name. Required for submit,
    /// update, and cancel operations; optional for create.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "CoreProgram")]
    pub name: Option<CoreProgram>,
    /// Source fields whose values are derived from the action input.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, CoreProgram>,
    /// Expected source version for a guarded update. The evaluated value is
    /// carried as `expectedModified` to the connector perform contract.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "CoreProgram")]
    pub expected_modified: Option<CoreProgram>,
    /// Owner-scoped child-table replacements declared by this command.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub child_merges: Vec<ActionCommandChildMerge<CoreProgram>>,
}

/// A declarative owner-scoped complete desired set for one source child table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionCommandChildMerge<E> {
    /// Parent field holding the source child rows.
    pub field: String,
    /// Child row field that records Norn ownership.
    pub ownership_field: String,
    /// Expression yielding the owner marker written to each desired row.
    pub ownership_value: E,
    /// Child row field used to match an existing owned row.
    pub row_key_field: String,
    /// Expression yielding the complete desired row array.
    pub rows: E,
}

/// Closed set of outbound command operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionCommandOperation {
    /// Submit an existing source document.
    Submit,
    /// Create a source document.
    Create,
    /// Update an existing source document.
    Update,
    /// Cancel an existing source document.
    Cancel,
}

/// One entry of an action's declared write set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionWrite {
    pub entity_kind: String,
    pub change: WriteChange,
}

/// How an action changes an entity kind in its write set.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum WriteChange {
    Created,
    Modified,
    Deleted,
}

/// The compensating action that reverses this one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionCompensation {
    pub action_id: String,
}

/// Reference to the access definition that authorizes an action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccessRef {
    pub artifact_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// An MCP tool definition: the `Tool` shape of the Model Context Protocol
/// schema, revision 2026-07-28 (`schema/2026-07-28/schema.ts`, `interface
/// Tool` and `interface ToolAnnotations`).
///
/// Only the members an ActionIR projection populates are modelled: `name`,
/// `title`, `description`, `inputSchema`, `outputSchema`, `annotations`, and
/// `_meta` (which carries the lifecycle transition a tool fires). `icons` is
/// omitted (Norn has no source for it).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpTool {
    pub name: String,
    /// Display metadata for the tool.
    #[serde(flatten)]
    pub display: ToolDisplay,
    /// JSON Schema object; MCP requires `type: "object"` at the root.
    pub input_schema: JsonObject,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<JsonObject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<McpToolAnnotations>,
    /// MCP `_meta`: Norn keys use the `norn/` prefix.
    #[serde(rename = "_meta", default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<JsonObject>,
}

/// Display metadata for the tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolDisplay {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// MCP `ToolAnnotations` (revision 2026-07-28). All members are hints.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpToolAnnotations {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Operation effects advertised to the client.
    #[serde(flatten)]
    pub effects: ToolEffectHints,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
}

/// Operation effects advertised to the client.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolEffectHints {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotent_hint: Option<bool>,
}

/// A closed quantity intent. Ledger/template identities come from the admitted
/// definition; callers supply only schema-checked values and optimistic fences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionQuantityEffect {
    /// Fixed cell-local ledger selected by the installer.
    pub ledger_id: String,
    /// Input field carrying the complete v2 balance-version read set. This
    /// transport field is excluded from an upsert's business property writes.
    /// When omitted, the host resolves current balance versions inside its
    /// single-writer commit transaction.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::members::present_non_null"
    )]
    #[schemars(with = "String")]
    pub balance_versions_field: Option<String>,
    /// The admitted operation; configuration, opening posts and partial
    /// resolution are intentionally outside the ordinary action vocabulary.
    pub operation: ActionQuantityOperation,
}

/// Ordinary quantity-backed actions can reserve or fully post a reservation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ActionQuantityOperation {
    /// Reserve the pinned template with exact string-valued parameters.
    Reserve {
        /// Input field naming the reservation.
        reservation_id_field: String,
        /// Fixed template in the configured ledger's admitted pack.
        template_id: String,
        /// Pack parameter to exact input field, including its pinned scale.
        parameters: BTreeMap<String, ActionQuantityParameter>,
        /// Exclusive deadline offset from the trusted cell clock.
        ttl_ms: crate::WholeNumber,
    },
    /// Post one complete vector from the pinned template.
    Post {
        /// Input field naming the immutable posting.
        posting_id_field: String,
        /// Fixed template in the admitted ledger.
        template_id: String,
        /// Exact input field and scale for every parameter.
        parameters: BTreeMap<String, ActionQuantityParameter>,
    },
    /// Post all remaining legs of the named reservation.
    PostReservation {
        /// Input field naming the reservation.
        reservation_id_field: String,
        /// Input field naming the immutable posting.
        posting_id_field: String,
    },
}

/// Exact parameter binding; no float or caller-selected scale crosses this boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionQuantityParameter {
    /// Input field containing the canonical unscaled integer string.
    pub field: String,
    /// Scale expected by the pinned template parameter.
    pub scale: crate::WholeNumber,
}

/// Declare a typed link inside the action's checked proposal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionCreateLink {
    /// Optional source written by the same synchronous proposal.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::members::present_non_null"
    )]
    #[schemars(with = "ActionLinkSource")]
    pub source: Option<ActionLinkSource>,
    /// Link declared on the source object type.
    pub link: String,
    /// Fixed concrete target type.
    pub target_type: String,
    /// Required input field naming a single captured or proposed target.
    /// Mutually exclusive with [`Self::target_ids_field`].
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target_id_field: String,
    /// Optional string-array input field naming multiple targets for a `to: "many"` link.
    /// Mutually exclusive with [`Self::target_id_field`].
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::members::present_non_null"
    )]
    #[schemars(with = "String")]
    pub target_ids_field: Option<String>,
}

impl ActionCreateLink {
    /// Returns the declared input field carrying target id(s), whether singular
    /// (`targetIdField`) or plural (`targetIdsField`).
    #[must_use]
    pub fn input_field(&self) -> &str {
        self.target_ids_field
            .as_deref()
            .filter(|_| self.target_id_field.is_empty())
            .unwrap_or(&self.target_id_field)
    }
}

/// A declared input-key source for a link within one action proposal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionLinkSource {
    /// Concrete type of an object written by the synchronous closure.
    pub object_type: String,
    /// Required string input field containing its identity.
    pub id_field: String,
}

impl<'de> Deserialize<'de> for ActionLinkSource {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Source {
            object_type: String,
            id_field: String,
        }
        let source: Source = crate::members::deserialize_object(deserializer)?;
        Ok(Self {
            object_type: source.object_type,
            id_field: source.id_field,
        })
    }
}

#[path = "action_trace.rs"]
mod action_trace;

pub use self::action_trace::{
    MAX_INTENT_REF_BYTES, MAX_TRACE_ID_BYTES, TraceContext, TraceContextError,
};
