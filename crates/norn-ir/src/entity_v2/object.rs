use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::interface::InterfaceName;
use super::invariant::Invariant;
use super::lifecycle::Lifecycle;
use super::link::{Link, LinkId};
use super::naming_series::NamingSeriesIR;
use super::property::{PROPERTY_TYPE_NAME_PATTERN, PropertyConstraints, PropertyType, is_false};
use super::status::ResourceStatus;
use crate::members::WholeNumber;
use crate::posting::AccountingLegDeclaration;
use crate::v2::core::CoreProgram;
use crate::{JsonValue, MarkingId};

pub const OBJECT_TYPE_NAME_PATTERN: &str =
    r"^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*\.[A-Z][A-Za-z0-9]*$";

pub const MEMBER_ID_PATTERN: &str = r"^[a-z][a-z0-9_]*$";

#[doc = " Qualified name of an object type: dotted lower-case namespace segments and"]
#[doc = " a PascalCase type name (`retail.Sku`, `hr.Employee`), the form v1"]
#[doc = " `objectKind` already uses. The namespace segments are the type's domain"]
#[doc = " namespace ([`Self::domain`])."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct ObjectTypeName(#[schemars(regex(pattern = OBJECT_TYPE_NAME_PATTERN))] pub String);

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct ConceptId(#[schemars(regex(pattern = OBJECT_TYPE_NAME_PATTERN))] pub String);

impl ObjectTypeName {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn domain(&self) -> Option<&str> {
        self.0.rsplit_once('.').map(|(domain, _)| domain)
    }

    #[must_use]
    pub fn local_name(&self) -> &str {
        self.0
            .rsplit_once('.')
            .map_or(self.0.as_str(), |(_, local)| local)
    }
}

#[doc = " Id of a property within its object type (`sku_code`), unique there."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct PropertyId(#[schemars(regex(pattern = MEMBER_ID_PATTERN))] pub String);

impl PropertyId {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[doc = " Name of a [`KeySpec`] within its object type (`primary`, `by_email`),"]
#[doc = " unique there."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct KeyName(#[schemars(regex(pattern = MEMBER_ID_PATTERN))] pub String);

impl KeyName {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

crate::members::ir_types! {
    #[doc = " An object type: its resource status, supertype, interfaces, properties,"]
    #[doc = " links, identity, invariants, and declared lifecycles."]
    #[doc = ""]
    #[doc = " The name's namespace is the type's domain namespace"]
    #[doc = " ([`ObjectTypeName::domain`]); there is no separate `domain` member."]
    #[doc = " Properties, links, and the inverse roles of links that target the type"]
    #[doc = " share one member name space."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ObjectTypeDef {
        #[doc = " FA-IMM-1: existing instances are append-only; subtypes inherit this flag."]
        #[serde(default, skip_serializing_if = "is_false")]
        pub immutable: bool,
        #[doc = " Unique name, across object types and interfaces, within the artifact"]
        #[doc = " set and against every installed base type."]
        pub name: ObjectTypeName,
        opt pub concept_id: ConceptId,
        #[doc = " Declared concept role; omission inherits, then defaults to `thing`."]
        opt pub role: crate::ConceptRole,
        opt pub description: String,
        #[doc = " The definition's resource status. Omitted means `active` (the"]
        #[doc = " canonical form omits it)."]
        #[serde(default, skip_serializing_if = "ResourceStatus::is_active")]
        pub status: ResourceStatus<ObjectTypeName>,
        #[doc = " The single supertype. The subtype inherits every property, key, and"]
        #[doc = " implemented interface, and may only narrow inherited properties."]
        opt pub extends: ObjectTypeName,
        #[doc = " Interfaces the type implements, in addition to those its supertypes"]
        #[doc = " implement. Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub implements: Vec<InterfaceName>,
        #[doc = " Declared properties, in presentation order: new properties, and"]
        #[doc = " narrowing overrides of inherited ones (same id). Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub properties: Vec<Property>,
        #[doc = " Declared links, in presentation order: new links, and narrowing"]
        #[doc = " overrides of inherited ones (same id). Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub links: Vec<Link>,
        #[doc = " Declared owned child collections. Each collection is backed by a"]
        #[doc = " declared many/from-one link and keeps membership and order as part of"]
        #[doc = " the parent's transactional write boundary. Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub owned_collections: Vec<OwnedChildCollection>,
        #[doc = " Declared keys. Each is unique among the type's live objects within one"]
        #[doc = " tenant scope and world, enforced at commit. Omitted when empty: every"]
        #[doc = " object always has its kernel-assigned object id, and a type need not"]
        #[doc = " declare a business key."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub identity: Vec<KeySpec>,
        #[doc = " Declared invariants, in addition to every supertype's. Omitted when"]
        #[doc = " empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub invariants: Vec<Invariant>,
        #[doc = " Declared lifecycles: the allowed transitions of `enum` properties, at"]
        #[doc = " most one per property. New lifecycles, and narrowing redeclarations of"]
        #[doc = " inherited ones (same property). Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub lifecycles: Vec<Lifecycle>,
        #[doc = " Classification markings inherited by the type and its properties."]
        #[doc = " Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub markings: Vec<MarkingId>,
        #[doc = " Marks this type's facts as GL legs for runtime balanced-posting checks."]
        #[doc = " Inherited by subtypes. Omitted for object types that are not GL legs."]
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub accounting_leg: Option<AccountingLegDeclaration>,
        #[doc = " Auditable waivers declaring intentional structural distinction from"]
        #[doc = " named object types (`STRUCT-FP-1`). Omitted when empty."]
        #[serde(
            default,
            rename = "distinctFrom",
            skip_serializing_if = "Vec::is_empty"
        )]
        pub distinct_from: Vec<DistinctFromWaiver>,
        #[doc = " Substructural consumption discipline (`unrestricted`, `affine`, or `linear`)."]
        #[doc = " Omitted on the wire when `unrestricted`."]
        #[serde(default, skip_serializing_if = "ConsumptionMode::is_unrestricted")]
        pub consumption: ConsumptionMode,
    }
}

#[doc = " Substructural instance consumption discipline (`unrestricted < affine < linear`)."]
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Default,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ConsumptionMode {
    #[doc = " Instances may be read, mutated, or left open indefinitely (default)."]
    #[default]
    Unrestricted,
    #[doc = " Instances may be consumed at most once (no double-spend; may expire or cancel unused)."]
    Affine,
    #[doc = " Instances must be consumed exactly once (no double-spend and no stranded non-terminal states)."]
    Linear,
}

impl ConsumptionMode {
    #[must_use]
    pub const fn is_unrestricted(&self) -> bool {
        matches!(self, Self::Unrestricted)
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unrestricted => "unrestricted",
            Self::Affine => "affine",
            Self::Linear => "linear",
        }
    }
}

#[doc = " Auditable waiver declaring why an object type is intentionally distinct"]
#[doc = " from another structurally similar or isomorphic object type (`STRUCT-FP-1`)."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DistinctFromWaiver {
    #[doc = " Qualified name of the object type this type is declared distinct from."]
    pub target: ObjectTypeName,
    #[doc = " Non-empty, human-reviewable rationale explaining the distinction."]
    pub reason: String,
}

#[doc = " A declared, parent-owned ordered collection of child objects."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnedChildCollection {
    #[doc = " The parent-to-child link that owns the collection."]
    pub id: LinkId,
    #[doc = " Exact child object type accepted by the owning link."]
    pub child_type: ObjectTypeName,
    #[doc = " Stable child property equal to the child fact key."]
    pub row_id_property: PropertyId,
    #[doc = " Stored exact-integer property holding dense 1-based row order."]
    pub ordering_key: PropertyId,
    #[doc = " Whether parent deletion cascades through these rows."]
    pub cascade_on_parent_delete: bool,
    #[doc = " Maximum live rows (bounded by the platform limit of 100)."]
    pub max_rows: WholeNumber,
}

#[doc = " ORIGIN-DATAFLOW-1: declared write-origin provenance of a stored property."]
#[doc = ""]
#[doc = " Every non-`Caller` origin restricts which action mechanisms may write the"]
#[doc = " property at admission time (and `immutableAfterCreate` is additionally"]
#[doc = " enforced on every non-observation commit in `norn-kernel`), eliminating"]
#[doc = " caller-spoofed timestamps, derived calculations, and external evidence."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PropertyOrigin {
    #[doc = " Any validated caller input (the default when omitted)."]
    Caller,
    #[doc = " Authenticated principal subject id (`actor.subjectId`, `inputRequired: false`)."]
    Actor,
    #[doc = " Host-authenticated Function receipt (`acceptReceipt` `digestProperty` or `resultBindings`)."]
    Receipt,
    #[doc = " Server-side deterministic derivation (`derive` with `inputRequired: false`)."]
    Derived,
    #[doc = " Server commit clock (`clock.nowIso` / `clock.nowMillis`, `inputRequired: false`)."]
    Clock,
    #[doc = " Entity default value only (never caller-supplied)."]
    Default,
}

crate::members::ir_types! {
    #[doc = " One property of an object type."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct Property {
        #[doc = " FA-PROTECT-1: only sealed rule outputs may write this inherited field."]
        #[serde(default, skip_serializing_if = "is_false")]
        pub protected: bool,
        #[doc = " ORIGIN-DATAFLOW-1: declared write-origin constraint for this property."]
        opt pub origin: PropertyOrigin,
        #[doc = " ORIGIN-DATAFLOW-1: once created, no update, patch, or transition may overwrite this property."]
        #[serde(default, skip_serializing_if = "PropertyUpdatePolicy::is_disabled")]
        #[schemars(with = "bool")]
        pub immutable_after_create: PropertyUpdatePolicy,
        #[doc = " Unique id within the object type."]
        pub id: PropertyId,
        opt pub description: String,
        #[doc = " The value kind: inline, or a shared property type through `ref`."]
        #[serde(rename = "type")]
        pub property_type: PropertyType,
        #[doc = " Constraints on this property's values, in addition to those of a"]
        #[doc = " `ref`'d shared type. Omitted when empty."]
        #[serde(default, skip_serializing_if = "PropertyConstraints::is_empty")]
        pub constraints: PropertyConstraints,
        #[doc = " The value a new object takes when its creator supplies none."]
        opt pub default: DefaultValue,
        #[doc = " Classification markings declared on this property. Markings from"]
        #[doc = " property types, interfaces, supertypes, and computed inputs are unioned"]
        #[doc = " by the checker and cannot be removed by narrowing. Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub markings: Vec<MarkingId>,
        #[doc = " A total Core program over direct properties of the current snapshot."]
        #[doc = " Its result must fit the declared type. Actions cannot write it."]
        opt pub computed: CoreProgram,
        #[doc = " Optional sibling property name carrying the ISO 4217 currency code for"]
        #[doc = " this monetary amount property."]
        #[serde(rename = "currencyField")]
        opt pub currency_field: String,
        #[doc = " Optional semantic unit identifier (e.g. UCUM unit code) for measure"]
        #[doc = " display and ontology-anchored UI enforcement."]
        #[serde(rename = "semanticUnit")]
        opt pub semantic_unit: String,
        #[doc = " Text about the person this record is. Every copy outside the answer to"]
        #[doc = " an authorized reader is encrypted with that person's own key."]
        opt pub personal: PersonalText,
    }

    #[doc = " The limit of a personal text, counted before it is encrypted."]
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct PersonalText {
        #[doc = " From 1 to 16382 UTF-8 bytes."]
        pub max_bytes: u32,
    }
}

pub const PERSONAL_TEXT_MAX_BYTES: u32 = 16_382;

pub const SEALED_TEXT_MAX_BYTES: u32 = 24_576;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(from = "bool", into = "bool")]
pub enum PropertyUpdatePolicy {
    #[default]
    Updatable,
    CreateOnly,
}

impl PropertyUpdatePolicy {
    #[must_use]
    pub const fn is_create_only(self) -> bool {
        matches!(self, Self::CreateOnly)
    }

    const fn is_disabled(&self) -> bool {
        !self.is_create_only()
    }
}

impl From<bool> for PropertyUpdatePolicy {
    fn from(enabled: bool) -> Self {
        if enabled {
            Self::CreateOnly
        } else {
            Self::Updatable
        }
    }
}

impl From<PropertyUpdatePolicy> for bool {
    fn from(value: PropertyUpdatePolicy) -> Self {
        value.is_create_only()
    }
}

impl Property {
    #[must_use]
    pub const fn is_read_only(&self) -> bool {
        self.computed.is_some()
    }
}

#[doc = " A literal default value of a property's type (any JSON except `null`)."]
#[doc = ""]
#[doc = " The literal's shape per kind (checked by `norn-checker`): a string for"]
#[doc = " `text`, `enum`, `date`, and `timestamp`; an exact decimal string for"]
#[doc = " `integer` and `decimal`; a boolean for `boolean`; any JSON for `json-ext`."]
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(transparent)]
#[schemars(extend("not" = { "type": "null" }))]
pub struct DefaultValue(pub JsonValue);

impl<'de> Deserialize<'de> for DefaultValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        match JsonValue::deserialize(deserializer)? {
            JsonValue::Null => Err(serde::de::Error::custom(
                "a default must not be null; omit it instead",
            )),
            value @ (JsonValue::Bool(_)
            | JsonValue::Number(_)
            | JsonValue::String(_)
            | JsonValue::Array(_)
            | JsonValue::Object(_)) => Ok(Self(value)),
        }
    }
}

crate::members::ir_types! {
    #[doc = " One declared key: an ordered list of property ids."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct KeySpec {
        #[doc = " Unique name within the object type."]
        pub name: KeyName,
        #[doc = " The key's components, in tuple order: one id for a single key, several"]
        #[doc = " for a composite key. Each names a stored, non-nullable property of an"]
        #[doc = " admissible kind."]
        pub properties: Vec<PropertyId>,
        #[doc = " Generates one stored text component of this key inside the atomic"]
        #[doc = " create commit. Omitted for caller-supplied keys."]
        opt pub naming_series: NamingSeriesIR,
        #[doc = " How key values are normalized and matched. Omitted: components compare"]
        #[doc = " exactly as stored."]
        opt pub rule: IdentityRule,
    }

    #[doc = " A declared identity rule: normalization applied to key components before"]
    #[doc = " comparison, and the entity-resolution policy that matches incoming records"]
    #[doc = " to existing objects (resolves the reference and runs the policy)."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct IdentityRule {
        #[doc = " Per-component normalization, applied in step order. Omitted when"]
        #[doc = " empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub normalize: Vec<ComponentNormalization>,
        #[doc = " Name of the entity-resolution policy artifact. Omitted:"]
        #[doc = " records match only on equal normalized key values."]
        opt pub match_policy: ResolutionPolicyName,
    }
}

#[doc = " Dotted, lower-case name of an entity-resolution policy artifact"]
#[doc = " (`party.email_exact`); same grammar as a property type name"]
#[doc = " ([`super::property::PROPERTY_TYPE_NAME_PATTERN`])."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct ResolutionPolicyName(
    #[schemars(regex(pattern = PROPERTY_TYPE_NAME_PATTERN))] pub String,
);

impl ResolutionPolicyName {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[doc = " The normalization steps for one key component."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComponentNormalization {
    #[doc = " A component of the enclosing key; its kind must be `text`."]
    pub property: PropertyId,
    #[doc = " Steps, applied in order; non-empty."]
    pub steps: Vec<Normalization>,
}

#[doc = " A deterministic text normalization step."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum Normalization {
    #[doc = " Remove leading and trailing Unicode whitespace."]
    Trim,
    #[doc = " Replace each run of Unicode whitespace with one space."]
    CollapseWhitespace,
    #[doc = " Unicode default lower-casing."]
    Lowercase,
    #[doc = " Unicode default upper-casing."]
    Uppercase,
    #[doc = " Unicode Normalization Form C."]
    Nfc,
    #[doc = " Unicode Normalization Form KC (compatibility composition)."]
    Nfkc,
}
