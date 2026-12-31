#![allow(
    missing_docs,
    reason = "TODO(rust-safety): undocumented public items; document then remove"
)]
#![allow(
    clippy::pedantic,
    reason = "TODO(rust-safety): pedantic findings; fix then remove"
)]
#![deny(
    clippy::float_arithmetic,
    clippy::integer_division,
    clippy::modulo_arithmetic,
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

use schemars::{JsonSchema, Schema, schema_for};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub mod access;
pub mod access_scope;
pub mod action;
pub mod aggregate_input;
pub mod calendar;
pub mod cell_id;
pub mod data_quality;
pub mod entitlement;
pub mod entity_v2;
pub mod epoch;
pub mod exact_sum;
pub mod fact_change;
pub mod function;
pub mod i18n;
mod i18n_core;
pub mod identifier_limits;
mod integer_text;
pub mod jdm;
pub mod labels;
pub mod limit_profile;
pub mod lineage;
pub mod logical_effect;
pub mod mapping;
pub mod marking;
pub mod marking_wire;
pub mod members;
pub mod membership;
pub mod metric;
pub mod osi;
pub mod pack_binding;
pub mod page;
#[allow(
    missing_docs,
    reason = "exact posting wire contract moved unchanged from accounting"
)]
pub mod posting;
pub mod provenance;
pub mod qualified_ref;
pub mod quantity_ledger;
pub mod rounding;
pub mod rule;
pub mod runtime;
pub mod setting;
pub mod technical_view;
pub mod v2;

pub use access::{
    AccessIr, ApprovalPolicyRoot, ObligationPolicyRoot, PolicyObligation, PolicyRoot,
};
pub use action::{
    ACTOR_SUBJECT_STAMP, AccessRef, ActionCommand, ActionCommandChildMerge, ActionCommandOperation,
    ActionCompensation, ActionCreateLink, ActionInputDerivation, ActionInterval,
    ActionIntervalBound, ActionLinkSource, ActionQuantityEffect, ActionQuantityOperation,
    ActionQuantityParameter, ActionRoot, ActionRuleRef, ActionSpec, ActionSpecError,
    ActionUiEffect, ActionUiEffects, ActionWrite, CLOCK_NOW_ISO_STAMP, CLOCK_NOW_MILLIS_STAMP,
    MAX_INTENT_REF_BYTES, MAX_TRACE_ID_BYTES, McpTool, McpToolAnnotations, SliceReadPolicy,
    TraceContext, TraceContextError, V2_EXTENSION_SLOT, V2ActionEnvelope, WriteChange,
    is_actor_subject_stamp, is_clock_now_iso_stamp, is_clock_now_millis_stamp, is_clock_stamp,
};
pub use aggregate_input::{ActionAggregateInput, AggregateFunction, AggregateWindow};
pub use data_quality::{DataQualityOutcome, DataQualityRuleRef, InvariantOwner};
pub use entitlement::{
    Entitlement, EntitlementCondition, EntitlementGrantee, EntitlementSource, EntitlementStatus,
    ObjectRef,
};
pub use entity_v2::concept_role::{ConceptRole, RoleConflict};
pub use entity_v2::extension::{
    EXTENSION_MEMBER_SEPARATOR, EXTENSION_NAMESPACE_PATTERN, ExtensionNamespace,
    ObjectTypeExtension,
};
pub use entity_v2::interface::{InterfaceDef, InterfaceName, InterfaceProperty};
pub use entity_v2::invariant::{ConstraintClass, Invariant, InvariantId};
pub use entity_v2::lifecycle::{
    FiringRefusal, Lifecycle, LifecycleEnding, LifecycleEvent, LifecycleIgnore, LifecycleOutcome,
    LifecyclePathProperty, Transition, TransitionId, TransitionMode, TransitionTrigger,
    codes as lifecycle_codes, declared_lifecycle_properties,
    declared_lifecycle_properties_with_interfaces, effective_lifecycles,
    effective_lifecycles_with_interfaces,
};
pub use entity_v2::link::{InterfaceLink, Link, LinkCardinality, LinkId, Multiplicity};
pub use entity_v2::naming_series::{
    NamingCounterSeed, NamingGapPolicy, NamingResetPolicy, NamingSeriesIR,
};
pub use entity_v2::object::{
    ComponentNormalization, ConceptId, ConsumptionMode, DefaultValue, DistinctFromWaiver,
    IdentityRule, KeyName, KeySpec, MEMBER_ID_PATTERN, Normalization, OBJECT_TYPE_NAME_PATTERN,
    ObjectTypeDef, ObjectTypeName, OwnedChildCollection, Property, PropertyId, PropertyOrigin,
    PropertyUpdatePolicy, ResolutionPolicyName,
};
pub use entity_v2::property::{
    DECIMAL_LITERAL_PATTERN, DecimalLiteral, EnumValue, ISO_4217, PROPERTY_TYPE_NAME_PATTERN,
    PropertyAdditivity, PropertyConstraints, PropertyKind, PropertyType, PropertyTypeDef,
    PropertyTypeName, RecordMember, TextFormat, TimezonePolicy, UnitRef, UnitSystem,
    is_currency_code,
};
pub use entity_v2::status::{CALENDAR_DATE_PATTERN, CalendarDate, ResourceStatus};
pub use entity_v2::{
    ENTITY_IR_V2_DEFINITION_MEMBERS, ENTITY_IR_V2_VERSION, EntityAuthorityDomain,
    EntityExtensionRootV2, EntityInterfaceRootV2, EntityIrVersion, EntityMutationAuthority,
    EntityRoot, EntityRootV2, MarkingCatalogRootV2, PropertyTypeCatalogRootV2,
    interface_def_schema, object_type_def_schema, object_type_extension_schema,
    property_type_def_schema,
};
pub use epoch::{
    AuditStatus, AuditUnavailableReason, EpochHeader, EpochHeaderPreimage, EpochTransitionPreimage,
    EpochTransitionRecord, EvaluatorArtifactPin, MigrationRecord, RecordSignature,
    SemanticChangeOp, SplitForwardingPreimage, SplitForwardingRecord,
};
pub use exact_sum::{Amount, ExactSum};
pub use fact_change::{
    FACT_CHANGE_MEMBERS, FACT_CHANGE_REQUIRED_MEMBERS, FactChange, FactChangeOp, fact_change_schema,
};
pub use i18n::{
    LocaleText, WidgetMessage, WidgetMessageText, WidgetText, message_id as widget_message_id,
};
pub use labels::{
    GlossaryLock, GlossaryMode, LabelCatalogRoot, LabelEntry, LabelReview, LabelTarget, PluralForms,
};
pub use limit_profile::{
    DecideBudget, EnvelopeLimits, HelperLimits, LIMIT_PROFILE_HASH_PROFILE, LimitProfileRef,
    MAX_SQLITE_COLUMNS_PER_TABLE, MemoryLimits, NORN_LIMITS_PROFILE_ID, NORN_LIMITS_V1_SHA256,
    NORN_LIMITS_V1_VERSION, ResourceLimitProfile, SliceLimits, TurnBudget, ValueBoundViolation,
    ValueLimits,
};
pub use lineage::{
    DecisionRef, LineageCommit, LineageInput, LineageLink, LineageObject, LineageObservation,
    LineageTrigger, commit_stable_id, object_stable_id,
};
pub use logical_effect::{
    CanonicalDefinitionPreimage, CommitEnvelopeV2, DOMAIN_COMMIT_ENVELOPE_NEXT,
    DOMAIN_COMMIT_ENVELOPE_V2, DOMAIN_DECISION_INPUT, DOMAIN_DEFINITION_CONTENT,
    DOMAIN_EPOCH_HEADER, DOMAIN_EPOCH_TRANSITION, DOMAIN_LOGICAL_EFFECT, DOMAIN_MIGRATION,
    DOMAIN_RECEIPT_ENVELOPE_V2, DOMAIN_RECEIPT_V2, DOMAIN_SPLIT_FORWARD, DOMAIN_STATE_ROOT,
    FORBIDDEN_STORAGE_KEYS, FORMAT_TAG, FORMAT_TAG_NEXT, FORMAT_TAG_V14, LogicalConsumedClaim,
    LogicalDefinitionVersion, LogicalEffectRecord, LogicalFactMutation, LogicalFactOp,
    LogicalLinkMutation, LogicalLinkOp, LogicalMarkingAssignment, LogicalMarkingOp,
    LogicalOutboxIntent, LogicalQuantityDelta, LogicalReceiptRef, LogicalStateClaimEntry,
    LogicalStateDefinition, LogicalStateError, LogicalStateFactEntry, LogicalStateLink,
    LogicalStateMarkingEntry, LogicalStateOutbox, LogicalStateQuantityEntry, LogicalStateReceipt,
    LogicalStateSnapshot, LogicalStateTimerEntry, LogicalTimerEffect, LogicalTimerOp,
    NormalizedLogicalConsumedClaim, NormalizedLogicalEffectRecord, NormalizedLogicalFactMutation,
    NormalizedLogicalLinkMutation, NormalizedLogicalMarkingAssignment,
    NormalizedLogicalOutboxIntent, NormalizedLogicalQuantityDelta, NormalizedLogicalTimerEffect,
    NormalizedReceiptCore, NormalizedReceiptEnvelopeV2, ReceiptEnvelopeV2,
    canonical_commitment_hex, check_utc_timestamp,
};
pub use marking::{MARKING_ID_PATTERN, MarkingId, MarkingIr, MarkingSeverity, MaskPolicy};
pub use members::{IrVersion01, WholeNumber};
pub use membership::{MembershipKeepers, MembershipRoot};
pub use metric::{MetricDefinition, metric_definition_schema, metric_ir_schema};
pub use page::{
    PageActionBinding, PageDefinitionRef, PageGroup, PageNode, PageRoot, PageSourceRef,
    SCREEN_IR_V1_VERSION, page_root_schema,
};
pub use provenance::{
    FactRef, InstanceProvenance, MappingVersion, ProvenancedInstance, SourceRecordRef,
    UTC_TIMESTAMP_PATTERN, UtcTimestamp, instance_provenance_schema,
};
pub use qualified_ref::{
    CellIdError, DOMAIN_QUALIFIED_FACT_REF, MAX_CELL_ID_BYTES, NormalizedFactRef, QualifiedFactRef,
};
pub use rounding::Rounding;
pub use rule::{
    HoldsRoleAt, JsonObject, PrincipalInputDeclaration, PrincipalInputKind, SliceDeclaration,
    SliceKey,
};
pub use runtime::{Decimal, RuntimeObject, RuntimeValue, RuntimeValueError, hex};
pub use setting::{
    SettingReview, SettingReviewState, SettingRoot, SettingSupersedes, SettingValue,
    SettingValueType,
};
pub use technical_view::{LineageRelation, TECHNICAL_NAMESPACE, TechnicalType, is_technical_type};

pub use norn_canonical::{JsonNumber, JsonNumberKind, counters, json_tree_from_value};

pub mod canonical {
    pub use norn_canonical::{
        CanonicalJsonError, HashProfile, JsonValue, canonical_json_byte_len,
        canonical_json_exact_of, canonical_json_of, canonical_json_pretty_of, canonicalize_json,
        digest_of, domain_hash_hex, legacy_hash_value, nfc, parse_json, parse_json_tokens,
        parse_json_verbatim, serialize, write_canonical_string,
    };
}

pub const SUPPORTED_IR_VERSION: &str = "0.1";

pub mod artifact_governance;
pub use artifact_governance::{ArtifactKind, ArtifactLifecycle, direct_artifact_write_allowed};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScopeRef {
    pub org_id: Option<String>,
    pub tenant_id: Option<String>,
    pub workspace_id: Option<String>,
    pub environment_id: Option<String>,
    pub business_unit_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactRef {
    pub artifact_id: String,
    pub kind: ArtifactKind,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactDependency {
    pub artifact_id: String,
    pub kind: ArtifactKind,
    pub version: Option<String>,
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProvenanceSource {
    AuthoringSdk,
    Agent,
    Migration,
    Import,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactProvenance {
    pub source: ProvenanceSource,
    pub source_path: Option<String>,
    pub actor_id: Option<String>,
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Number(
        #[serde(serialize_with = "members::serialize_json_number")]
        #[schemars(with = "f64")]
        f64,
    ),
    String(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    #[must_use]
    pub fn as_object(&self) -> Option<&BTreeMap<String, JsonValue>> {
        match self {
            Self::Object(map) => Some(map),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::String(_) | Self::Array(_) => None,
        }
    }

    pub fn decode<T: serde::de::DeserializeOwned>(&self) -> Result<T, String> {
        T::deserialize(serde::de::IntoDeserializer::into_deserializer(self.clone()))
            .map_err(|error: serde::de::value::Error| error.to_string())
    }

    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text.as_str()),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::Array(_) | Self::Object(_) => None,
        }
    }

    #[must_use]
    pub fn as_string(&self) -> Option<&str> {
        self.as_str()
    }

    #[must_use]
    pub fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            Self::Array(items) => Some(items.as_slice()),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::String(_) | Self::Object(_) => {
                None
            }
        }
    }

    #[must_use]
    pub const fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(flag) => Some(*flag),
            Self::Null | Self::Number(_) | Self::String(_) | Self::Array(_) | Self::Object(_) => {
                None
            }
        }
    }
}

impl<'de> Deserialize<'de> for JsonValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        norn_canonical::deserialize_json_tree(deserializer)
    }
}

pub struct JsonValueDeserializer<E> {
    value: JsonValue,
    marker: std::marker::PhantomData<E>,
}

impl<'de, E: serde::de::Error> serde::de::IntoDeserializer<'de, E> for JsonValue {
    type Deserializer = JsonValueDeserializer<E>;

    fn into_deserializer(self) -> Self::Deserializer {
        JsonValueDeserializer {
            value: self,
            marker: std::marker::PhantomData,
        }
    }
}

impl<'de, E: serde::de::Error> serde::Deserializer<'de> for JsonValueDeserializer<E> {
    type Error = E;

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value, E>
    where
        V: serde::de::Visitor<'de>,
    {
        match self.value {
            JsonValue::Null => visitor.visit_unit(),
            JsonValue::Bool(value) => visitor.visit_bool(value),
            JsonValue::Number(value) => crate::members::visit_json_number(value, visitor),
            JsonValue::String(value) => visitor.visit_string(value),
            JsonValue::Array(values) => {
                let mut access = serde::de::value::SeqDeserializer::new(values.into_iter());
                let output = visitor.visit_seq(&mut access)?;
                access.end()?;
                Ok(output)
            }
            JsonValue::Object(entries) => {
                let mut access = serde::de::value::MapDeserializer::new(entries.into_iter());
                let output = visitor.visit_map(&mut access)?;
                access.end()?;
                Ok(output)
            }
        }
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value, E>
    where
        V: serde::de::Visitor<'de>,
    {
        match self.value {
            JsonValue::Null => visitor.visit_none(),
            JsonValue::Bool(_)
            | JsonValue::Number(_)
            | JsonValue::String(_)
            | JsonValue::Array(_)
            | JsonValue::Object(_) => visitor.visit_some(self),
        }
    }

    fn deserialize_newtype_struct<V>(self, _name: &'static str, visitor: V) -> Result<V::Value, E>
    where
        V: serde::de::Visitor<'de>,
    {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, E>
    where
        V: serde::de::Visitor<'de>,
    {
        use serde::de::IntoDeserializer;
        match self.value {
            JsonValue::String(variant) => visitor.visit_enum(variant.into_deserializer()),
            JsonValue::Object(entries) if entries.len() == 1 => {
                visitor.visit_enum(serde::de::value::MapAccessDeserializer::new(
                    serde::de::value::MapDeserializer::new(entries.into_iter()),
                ))
            }
            JsonValue::Null
            | JsonValue::Bool(_)
            | JsonValue::Number(_)
            | JsonValue::Array(_)
            | JsonValue::Object(_) => Err(serde::de::Error::invalid_type(
                serde::de::Unexpected::Other("non-enum JSON value"),
                &"a string or single-key object",
            )),
        }
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map struct
        identifier ignored_any
    }
}

impl norn_canonical::JsonTree for JsonValue {
    fn null() -> Self {
        Self::Null
    }

    fn boolean(value: bool) -> Self {
        Self::Bool(value)
    }

    fn number(value: norn_canonical::JsonNumber) -> Self {
        Self::Number(value.as_f64())
    }

    fn string(value: String) -> Self {
        Self::String(value)
    }

    fn array(values: Vec<Self>) -> Self {
        Self::Array(values)
    }

    fn object(entries: Vec<(String, Self)>) -> Self {
        Self::Object(entries.into_iter().collect())
    }
}

crate::members::ir_types! {
    #[doc = " Closed, declarative authority-bearing operations admitted by ActionIR."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(
        tag = "kind",
        rename_all = "snake_case",
        rename_all_fields = "camelCase",
        deny_unknown_fields
    )]
    pub enum ActionEffectProgram {
        UpsertInputObject {
            object_id_field: String,
            object_kind: String,
            entity_artifact_id: String,
            entity_artifact_version: String,
            #[serde(default, skip_serializing_if = "UpsertWriteMode::is_upsert")]
            write_mode: UpsertWriteMode,
        },
        FireTransition {
            object_id_field: String,
            object_kind: String,
            entity_artifact_id: String,
            entity_artifact_version: String,
            lifecycle: PropertyId,
            transition: TransitionId,
            opt accept_receipt: ReceiptAcceptance,
            #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
            set_fields: BTreeMap<PropertyId, String>,
        },
        MutateParentWithRows {
            object_id_field: String,
            object_kind: String,
            entity_artifact_id: String,
            entity_artifact_version: String,
            parent_values_field: String,
            row_ops_field: String,
            parent_version_field: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            parent_delete_field: Option<String>,
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            collections: Vec<OwnedCollectionAction>,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionEffectTarget<'a> {
    pub object_id_field: &'a str,
    pub object_kind: &'a str,
    pub entity_artifact_id: &'a str,
    pub entity_artifact_version: &'a str,
}

impl ActionEffectProgram {
    #[must_use]
    pub fn target(&self) -> ActionEffectTarget<'_> {
        match self {
            Self::UpsertInputObject {
                object_id_field,
                object_kind,
                entity_artifact_id,
                entity_artifact_version,
                ..
            }
            | Self::FireTransition {
                object_id_field,
                object_kind,
                entity_artifact_id,
                entity_artifact_version,
                ..
            }
            | Self::MutateParentWithRows {
                object_id_field,
                object_kind,
                entity_artifact_id,
                entity_artifact_version,
                ..
            } => ActionEffectTarget {
                object_id_field,
                object_kind,
                entity_artifact_id,
                entity_artifact_version,
            },
        }
    }

    #[must_use]
    pub const fn changes(&self) -> &'static [WriteChange] {
        match self {
            Self::UpsertInputObject {
                write_mode: UpsertWriteMode::CreateOnly,
                ..
            } => &[WriteChange::Created],
            Self::UpsertInputObject {
                write_mode: UpsertWriteMode::DraftOnly { .. } | UpsertWriteMode::UpdateOnly,
                ..
            } => &[WriteChange::Modified],
            Self::UpsertInputObject { .. } => &[WriteChange::Created, WriteChange::Modified],
            Self::FireTransition { .. } => &[WriteChange::Modified],
            Self::MutateParentWithRows {
                parent_delete_field: Some(_),
                ..
            } => &[
                WriteChange::Created,
                WriteChange::Modified,
                WriteChange::Deleted,
            ],
            Self::MutateParentWithRows { .. } => &[WriteChange::Created, WriteChange::Modified],
        }
    }
}

#[doc = " RECEIPT-EFFECT-1: only a host-resolved reference may author receipt results."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReceiptAcceptance {
    pub reference_field: String,
    pub manifest_digest: function::Digest,
    pub digest_property: PropertyId,
    pub result_bindings: BTreeMap<PropertyId, PropertyId>,
}

#[doc = " Trusted row-level conditions and derivations for one owned collection."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnedCollectionAction {
    pub id: LinkId,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preconditions: Vec<v2::core::CoreProgram>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub derive: BTreeMap<PropertyId, v2::core::CoreProgram>,
}

#[doc = " Write guard for an action's object upsert."]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum UpsertWriteMode {
    #[default]
    Upsert,
    CreateOnly,
    DraftOnly {
        lifecycle: PropertyId,
        state: String,
    },
    UpdateOnly,
}

impl UpsertWriteMode {
    #[must_use]
    pub const fn is_upsert(&self) -> bool {
        matches!(self, Self::Upsert)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PayloadRootDecodeError;

impl std::fmt::Display for PayloadRootDecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("artifact payload must be a JSON object")
    }
}

impl std::error::Error for PayloadRootDecodeError {}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PayloadPresence {
    present: bool,
}

impl PayloadPresence {
    #[must_use]
    pub const fn is_absent(&self) -> bool {
        !self.present
    }
}

#[doc = " Canonical JSON object payload carried by an [`ArtifactEnvelope`]."]
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct OpaquePayload(pub BTreeMap<String, JsonValue>);

impl OpaquePayload {
    #[must_use]
    pub fn from_json_object(object: BTreeMap<String, JsonValue>) -> Self {
        Self(object)
    }

    #[must_use]
    pub fn to_json_value(&self) -> JsonValue {
        JsonValue::Object(self.0.clone())
    }
}

#[doc = " Policy artifact payload preserving `accessVersion` presence inspection for [`access`]."]
#[derive(Debug, Clone, PartialEq, Default, JsonSchema)]
#[schemars(with = "BTreeMap<String, JsonValue>")]
pub struct PolicyPayload {
    pub access_version: PayloadPresence,
    object: BTreeMap<String, JsonValue>,
}

impl PolicyPayload {
    #[must_use]
    pub fn from_json_object(object: BTreeMap<String, JsonValue>) -> Self {
        let present = object.contains_key("accessVersion");
        Self {
            access_version: PayloadPresence { present },
            object,
        }
    }

    #[must_use]
    pub fn to_json_value(&self) -> JsonValue {
        JsonValue::Object(self.object.clone())
    }
}

impl Serialize for PolicyPayload {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.object.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PolicyPayload {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        BTreeMap::<String, JsonValue>::deserialize(deserializer).map(Self::from_json_object)
    }
}

#[doc = " Canonical artifact payload paired with its [`ArtifactKind`]."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub enum ArtifactPayload {
    Entity(OpaquePayload),
    Relation(OpaquePayload),
    Action(OpaquePayload),
    Rule(OpaquePayload),
    Connector(OpaquePayload),
    Widget(OpaquePayload),
    Customization(OpaquePayload),
    Setting(OpaquePayload),
    BusinessPack(OpaquePayload),
    Policy(PolicyPayload),
    Derived(OpaquePayload),
    SourceSchema(OpaquePayload),
    Mapping(OpaquePayload),
    Law(OpaquePayload),
    DefinedConcept(OpaquePayload),
    Labels(OpaquePayload),
    Model(OpaquePayload),
    Membership(OpaquePayload),
}

impl ArtifactPayload {
    pub fn from_kind_json(
        kind: &ArtifactKind,
        value: JsonValue,
    ) -> Result<Self, PayloadRootDecodeError> {
        let JsonValue::Object(object) = value else {
            return Err(PayloadRootDecodeError);
        };
        Ok(Self::from_kind_object(kind, object))
    }

    #[must_use]
    pub fn from_kind_object(kind: &ArtifactKind, payload: BTreeMap<String, JsonValue>) -> Self {
        match kind {
            ArtifactKind::Entity => Self::Entity(OpaquePayload::from_json_object(payload)),
            ArtifactKind::Relation => Self::Relation(OpaquePayload::from_json_object(payload)),
            ArtifactKind::Action => Self::Action(OpaquePayload::from_json_object(payload)),
            ArtifactKind::Rule => Self::Rule(OpaquePayload::from_json_object(payload)),
            ArtifactKind::Connector => Self::Connector(OpaquePayload::from_json_object(payload)),
            ArtifactKind::Widget => Self::Widget(OpaquePayload::from_json_object(payload)),
            ArtifactKind::Customization => {
                Self::Customization(OpaquePayload::from_json_object(payload))
            }
            ArtifactKind::Setting => Self::Setting(OpaquePayload::from_json_object(payload)),
            ArtifactKind::BusinessPack => {
                Self::BusinessPack(OpaquePayload::from_json_object(payload))
            }
            ArtifactKind::Policy => Self::Policy(PolicyPayload::from_json_object(payload)),
            ArtifactKind::Derived => Self::Derived(OpaquePayload::from_json_object(payload)),
            ArtifactKind::SourceSchema => {
                Self::SourceSchema(OpaquePayload::from_json_object(payload))
            }
            ArtifactKind::Mapping => Self::Mapping(OpaquePayload::from_json_object(payload)),
            ArtifactKind::Law => Self::Law(OpaquePayload::from_json_object(payload)),
            ArtifactKind::DefinedConcept => {
                Self::DefinedConcept(OpaquePayload::from_json_object(payload))
            }
            ArtifactKind::Labels => Self::Labels(OpaquePayload::from_json_object(payload)),
            ArtifactKind::Model => Self::Model(OpaquePayload::from_json_object(payload)),
            ArtifactKind::Membership => Self::Membership(OpaquePayload::from_json_object(payload)),
        }
    }

    #[must_use]
    pub const fn kind(&self) -> ArtifactKind {
        match self {
            Self::Entity(_) => ArtifactKind::Entity,
            Self::Relation(_) => ArtifactKind::Relation,
            Self::Action(_) => ArtifactKind::Action,
            Self::Rule(_) => ArtifactKind::Rule,
            Self::Connector(_) => ArtifactKind::Connector,
            Self::Widget(_) => ArtifactKind::Widget,
            Self::Customization(_) => ArtifactKind::Customization,
            Self::Setting(_) => ArtifactKind::Setting,
            Self::BusinessPack(_) => ArtifactKind::BusinessPack,
            Self::Policy(_) => ArtifactKind::Policy,
            Self::Derived(_) => ArtifactKind::Derived,
            Self::SourceSchema(_) => ArtifactKind::SourceSchema,
            Self::Mapping(_) => ArtifactKind::Mapping,
            Self::Law(_) => ArtifactKind::Law,
            Self::DefinedConcept(_) => ArtifactKind::DefinedConcept,
            Self::Labels(_) => ArtifactKind::Labels,
            Self::Model(_) => ArtifactKind::Model,
            Self::Membership(_) => ArtifactKind::Membership,
        }
    }

    #[must_use]
    pub fn to_json_value(&self) -> JsonValue {
        match self {
            Self::Entity(p)
            | Self::Relation(p)
            | Self::Action(p)
            | Self::Rule(p)
            | Self::Connector(p)
            | Self::Widget(p)
            | Self::Customization(p)
            | Self::Setting(p)
            | Self::BusinessPack(p)
            | Self::Derived(p)
            | Self::SourceSchema(p)
            | Self::Mapping(p)
            | Self::Law(p)
            | Self::DefinedConcept(p)
            | Self::Labels(p)
            | Self::Model(p)
            | Self::Membership(p) => p.to_json_value(),
            Self::Policy(p) => p.to_json_value(),
        }
    }

    #[must_use]
    pub fn as_object_map(&self) -> &BTreeMap<String, JsonValue> {
        match self {
            Self::Entity(p)
            | Self::Relation(p)
            | Self::Action(p)
            | Self::Rule(p)
            | Self::Connector(p)
            | Self::Widget(p)
            | Self::Customization(p)
            | Self::Setting(p)
            | Self::BusinessPack(p)
            | Self::Derived(p)
            | Self::SourceSchema(p)
            | Self::Mapping(p)
            | Self::Law(p)
            | Self::DefinedConcept(p)
            | Self::Labels(p)
            | Self::Model(p)
            | Self::Membership(p) => &p.0,
            Self::Policy(p) => &p.object,
        }
    }
}

impl PartialEq<JsonValue> for ArtifactPayload {
    fn eq(&self, other: &JsonValue) -> bool {
        self.to_json_value() == *other
    }
}

impl PartialEq<ArtifactPayload> for JsonValue {
    fn eq(&self, other: &ArtifactPayload) -> bool {
        *self == other.to_json_value()
    }
}

#[doc = " A canonical artifact envelope."]
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(from = "ArtifactEnvelopeWire")]
pub struct ArtifactEnvelope {
    pub ir_version: String,
    pub artifact_id: String,
    pub namespace: String,
    pub name: String,
    pub version: String,
    pub lifecycle: ArtifactLifecycle,
    pub scope: ScopeRef,
    pub dependencies: Vec<ArtifactDependency>,
    pub provenance: ArtifactProvenance,
    pub payload: ArtifactPayload,
}

impl ArtifactEnvelope {
    #[must_use]
    pub const fn kind(&self) -> ArtifactKind {
        self.payload.kind()
    }
}

impl Serialize for ArtifactEnvelope {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        ArtifactEnvelopeSerializer {
            ir_version: &self.ir_version,
            artifact_id: &self.artifact_id,
            kind: self.kind(),
            namespace: &self.namespace,
            name: &self.name,
            version: &self.version,
            lifecycle: &self.lifecycle,
            scope: ScopeRefWire(&self.scope),
            dependencies: &self.dependencies,
            provenance: ArtifactProvenanceWire(&self.provenance),
            payload: self.payload.as_object_map(),
        }
        .serialize(serializer)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ArtifactEnvelopeSerializer<'a> {
    ir_version: &'a str,
    artifact_id: &'a str,
    kind: ArtifactKind,
    namespace: &'a str,
    name: &'a str,
    version: &'a str,
    lifecycle: &'a ArtifactLifecycle,
    scope: ScopeRefWire<'a>,
    dependencies: &'a [ArtifactDependency],
    provenance: ArtifactProvenanceWire<'a>,
    payload: &'a BTreeMap<String, JsonValue>,
}

pub(crate) struct ScopeRefWire<'a>(pub(crate) &'a ScopeRef);

impl Serialize for ScopeRefWire<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        if serializer.is_human_readable() {
            use serde::ser::SerializeMap as _;
            let scope = self.0;
            let fields = [
                ("orgId", &scope.org_id),
                ("tenantId", &scope.tenant_id),
                ("workspaceId", &scope.workspace_id),
                ("environmentId", &scope.environment_id),
                ("businessUnitId", &scope.business_unit_id),
            ];
            let mut map = serializer.serialize_map(Some(
                fields.iter().filter(|(_, value)| value.is_some()).count(),
            ))?;
            for (key, value) in fields {
                if let Some(value) = value {
                    map.serialize_entry(key, value)?;
                }
            }
            map.end()
        } else {
            self.0.serialize(serializer)
        }
    }
}

struct ArtifactProvenanceWire<'a>(&'a ArtifactProvenance);

impl Serialize for ArtifactProvenanceWire<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        if serializer.is_human_readable() {
            ArtifactProvenanceJson::from(self.0).serialize(serializer)
        } else {
            self.0.serialize(serializer)
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ArtifactProvenanceJson<'a> {
    source: &'a ProvenanceSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_path: Option<&'a String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    actor_id: Option<&'a String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    created_at: Option<&'a String>,
}

impl<'a> From<&'a ArtifactProvenance> for ArtifactProvenanceJson<'a> {
    fn from(provenance: &'a ArtifactProvenance) -> Self {
        Self {
            source: &provenance.source,
            source_path: provenance.source_path.as_ref(),
            actor_id: provenance.actor_id.as_ref(),
            created_at: provenance.created_at.as_ref(),
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "ArtifactEnvelope")]
struct ArtifactEnvelopeWire {
    ir_version: String,
    artifact_id: String,
    kind: ArtifactKind,
    namespace: String,
    name: String,
    version: String,
    lifecycle: ArtifactLifecycle,
    scope: ScopeRef,
    dependencies: Vec<ArtifactDependency>,
    provenance: ArtifactProvenance,
    payload: BTreeMap<String, JsonValue>,
}

impl From<ArtifactEnvelopeWire> for ArtifactEnvelope {
    fn from(wire: ArtifactEnvelopeWire) -> Self {
        Self {
            ir_version: wire.ir_version,
            artifact_id: wire.artifact_id,
            namespace: wire.namespace,
            name: wire.name,
            version: wire.version,
            lifecycle: wire.lifecycle,
            scope: wire.scope,
            dependencies: wire.dependencies,
            provenance: wire.provenance,
            payload: ArtifactPayload::from_kind_object(&wire.kind, wire.payload),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticRemediation {
    FixDefinition,
    UpgradeIr,
    ResolveDependency,
    CheckScope,
    Internal,
}

#[doc = " Structured refusal evidence shared by checker and transport projections."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RefusalReason {
    pub law: String,
    pub subject: String,
    pub values: BTreeMap<String, RuntimeValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<DataQualityRuleRef>,
}

pub fn refusal_reason_schema() -> Schema {
    schema_for!(RefusalReason)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    pub code: String,
    pub severity: DiagnosticSeverity,
    pub message: String,
    pub artifact_id: Option<String>,
    pub path: Option<String>,
    pub remediation: Option<DiagnosticRemediation>,
}

#[cfg(test)]
fn assert_hegel(cases: u64, property: impl FnMut(hegel::TestCase)) {
    let settings = hegel::Settings::new()
        .test_cases(cases)
        .derandomize(true)
        .database(hegel::Database::Disabled)
        .suppress_health_check([hegel::HealthCheck::TooSlow]);
    hegel::Hegel::new(property).settings(settings).run();
}

#[cfg(test)]
fn check_oracle<T, E>(
    domain: impl IntoIterator<Item = T>,
    law: impl FnMut(T) -> Result<(), E>,
) -> Result<(), E> {
    let mut cases = domain.into_iter().peekable();
    assert!(cases.peek().is_some(), "empty oracle domain");
    cases.try_for_each(law)
}
