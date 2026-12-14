//! Typed `BusinessPack` root: the payload of a `business_pack` artifact
//!
//! Today's validator accepts two forms, selected by `packKind`:
//!
//! - [`CompositionPackRoot`]: an exact-version set of artifacts that ship
//!   together (`packKind: "composition"`, or no `packKind` for IR `0.1`
//!   composition packs that predate the discriminator).
//! - [`OntologyPackRoot`]: a closed-world ontology profile — pinned sources,
//!   Norn-owned terms, reviewed external mappings, and closed promotion shapes
//!   (`packKind: "ontology"`). Semantic only: it never grants mutation
//!   authority.
//! - [`OntologyLinkRoot`]: checked term correspondences from one ontology
//!   pack into another, such as a system pack into the canon
//!   (`packKind: "link"`, norn#56). Semantic only: executable transforms stay
//!   `mapping` artifacts, which a correspondence may name but never embeds.
//!
//! Both forms are closed at the top. The composition form's artifact
//! references keep unchecked members in a flattened `additional` map (see
//! [`crate::members`]); every ontology object is closed, because the ontology
//! validator rejects unknown members at every level. Identifier namespaces,
//! date/IRI/hash formats, uniqueness, cross-references, and numeric ranges are
//! checker rules.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use std::collections::BTreeMap;

use crate::ScopeRef;
use crate::mapping::InterpretationEndpoint;
use crate::members::{IrVersion01, WholeNumber, one_of_forms, present_non_null};
use crate::rule::JsonObject;

/// Typed payload of a `business_pack` artifact.
///
/// The variants are distinguished by `packKind`, which the composition form
/// may omit, so the enum is untagged: the checker selects the form exactly as
/// the validator does (`packKind: "ontology"` → ontology form, otherwise the
/// composition form).
///
/// The published schema is a `oneOf`: the forms are disjoint because the
/// ontology form requires `packKind: "ontology"`, while the closed
/// composition form admits `packKind` only as `"composition"` or absent (the
/// legacy IR `0.1` form).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
#[schemars(transform = one_of_forms)]
pub enum BusinessPackRoot {
    Ontology(OntologyPackRoot),
    Link(OntologyLinkRoot),
    QuantityLedger(QuantityLedgerRoot),
    Composition(CompositionPackRoot),
}

/// The `packKind` discriminator of a business pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BusinessPackKind {
    Composition,
    Ontology,
    Link,
    QuantityLedger,
}

/// Versioned extension slot carrying 5-axis pack taxonomy metadata on a
/// `business_pack` (`{ "category": "foundation" | "domain" | "normative_overlay" | "connector" | "lexicon" }`).
pub const PACK_TAXONOMY_SLOT: &str = "norn.pack-taxonomy/1.0.0";

/// Orthogonal registry pack category across the 5-axis Norn ontology taxonomy (#47).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum PackCategory {
    /// L1 domain-neutral physics protected by a `ProfilePin`.
    Foundation,
    /// L2 pure business or vertical domain model with zero vendor lock-in.
    Domain,
    /// Orthogonal legal, regulatory, religious, or ethical normative overlay.
    NormativeOverlay,
    /// Vendor-specific source, mapping, and link adapter translating into Foundation/Domain packs.
    Connector,
    /// Presentation aliases, plurals, and localized UI strings (`Norn.lexicon`, zero model digest impact).
    Lexicon,
}

impl PackCategory {
    /// Wire name of this pack category.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Foundation => "foundation",
            Self::Domain => "domain",
            Self::NormativeOverlay => "normative_overlay",
            Self::Connector => "connector",
            Self::Lexicon => "lexicon",
        }
    }

    /// Parse a wire category string.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "foundation" => Some(Self::Foundation),
            "domain" => Some(Self::Domain),
            "normative_overlay" => Some(Self::NormativeOverlay),
            "connector" => Some(Self::Connector),
            "lexicon" => Some(Self::Lexicon),
            _ => None,
        }
    }
}

/// Immutable declaration activated by the definition install transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuantityLedgerRoot {
    pub pack_id: String,
    pub pack_version: String,
    pub pack_kind: QuantityLedgerKind,
    pub ledger: crate::quantity_ledger::LedgerPackIr,
    #[serde(deserialize_with = "crate::members::deserialize_u32")]
    #[schemars(with = "u32")]
    pub account_limit: u32,
    pub unrestricted_accounts: Vec<String>,
}

/// The discriminator for a quantity ledger declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum QuantityLedgerKind {
    QuantityLedger,
}

/// The only `packKind` literal of a composition pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CompositionPackKind {
    #[default]
    Composition,
}

/// The only `packKind` literal of an ontology pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OntologyPackKind {
    #[default]
    Ontology,
}

/// A composition pack: the exact artifact versions that ship together.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompositionPackRoot {
    pub pack_id: String,
    pub pack_version: String,
    /// Pack kind and provided capabilities.
    #[serde(flatten)]
    pub classification: CompositionPackClassification,
    /// Non-empty list of the pack's artifacts.
    pub artifacts: Vec<PackArtifactRef>,
    /// Declarations in the retained scoped graph; omitted when there are none.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<PackInstance>")]
    pub instances: Option<Vec<PackInstance>>,
    /// Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "JsonObject")]
    pub extensions: Option<JsonObject>,
}

/// Pack kind and provided capabilities.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CompositionPackClassification {
    /// Omitted by IR `0.1` composition packs; newly authored packs emit it.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "CompositionPackKind")]
    pub pack_kind: Option<CompositionPackKind>,
    /// Capabilities the pack provides.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<String>")]
    pub provides: Option<Vec<String>>,
}

impl CompositionPackRoot {
    /// Extract the declared 5-axis pack category from `extensions["norn.pack-taxonomy/1.0.0"]`,
    /// when present and valid.
    #[must_use]
    pub fn pack_category(&self) -> Option<PackCategory> {
        self.extensions
            .as_ref()?
            .get(PACK_TAXONOMY_SLOT)?
            .as_object()?
            .get("category")?
            .as_string()
            .and_then(PackCategory::parse)
    }
}

/// Keys of requirements are import aliases. Keys of offers are provided capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackBindings {
    pub requires: BTreeMap<String, EffectContract>,
    pub offers: BTreeMap<String, EffectContract>,
}

/// Exact semantic identities. Compatibility never grants execution authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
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

/// Match canonical receipt identity before resolving declarations and graph edges.
fn instance_identity<'de, D: serde::Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    String::deserialize(input).map(|id| norn_canonical::nfc(&id))
}

/// PACK-PIN-1: an opaque instance identity, pinned separately from its release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackInstanceRef {
    #[serde(deserialize_with = "instance_identity")]
    pub instance_id: String,
    pub pack: InterpretationEndpoint,
}

/// An effect offered by one exact instance in the obligation's scope.
/// Copy the provider into imports only after reviewing the effect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BindingProposal {
    pub provider: PackInstanceRef,
    pub effect: EffectContract,
}

/// Why the application still needs an explicit composition decision.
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

/// The declaration that needs attention. A dependency names an exact release
/// even if there is no installed provider instance yet.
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

/// One scoped review item. No alias or effect is invented for a dependency.
/// Proposals are bounded and advisory. The checker recomputes them on admission.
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
    /// Wire field names only, for an exact provider pin in the consumer's scope.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicting_fields: Vec<String>,
    pub proposals: Vec<BindingProposal>,
    pub proposal_count: u64,
}

impl PackInstance {
    /// Exact import endpoint, relative to this instance's scope.
    #[must_use]
    pub fn reference(&self) -> PackInstanceRef {
        PackInstanceRef {
            instance_id: self.instance_id.clone(),
            pack: self.pack.clone(),
        }
    }
}

/// A scoped declaration; imports and contained instances reference this same model.
/// Identity survives release upgrades. Structural admission grants no execution authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackInstance {
    #[serde(deserialize_with = "instance_identity")]
    pub instance_id: String,
    #[serde(
        deserialize_with = "instance_scope",
        serialize_with = "instance_scope_wire"
    )]
    #[schemars(schema_with = "instance_scope_schema")]
    pub scope: ScopeRef,
    pub pack: InterpretationEndpoint,
    pub imports: BTreeMap<String, PackInstanceRef>,
    pub instances: Vec<PackInstanceRef>,
}

fn instance_scope_wire<S: serde::Serializer>(
    scope: &ScopeRef,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    crate::ScopeRefWire(scope).serialize(serializer)
}

fn instance_scope_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let mut schema = ScopeRef::json_schema(generator);
    schema.insert("additionalProperties".into(), false.into());
    schema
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

/// One exact artifact version in a composition pack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PackArtifactRef {
    pub artifact_id: String,
    pub kind: PackArtifactKind,
    pub version: String,
    /// Members the validator does not check, kept verbatim.
    #[serde(flatten)]
    pub additional: JsonObject,
}

/// Artifact kinds a composition pack may contain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PackArtifactKind {
    Entity,
    Relation,
    Action,
    Rule,
    Connector,
    Widget,
    Customization,
    Setting,
    BusinessPack,
    Policy,
    /// A discovered source schema included in a mapping pack.
    SourceSchema,
    /// An interface-scoped source-to-Core mapping.
    Mapping,
    /// Scoped temporal law.
    Law,
    DefinedConcept,
    /// Localized labels; a downstream pack may label upstream definitions.
    Labels,
    /// A typed predictive model (`ModelIR`).
    Model,
    /// A derived relational view.
    Derived,
}

/// An ontology pack: a closed-world, semantic-only ontology profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OntologyPackRoot {
    /// In the opaque `norn.ontology-pack.*` namespace (checker rule).
    pub pack_id: String,
    pub pack_version: IrVersion01,
    pub pack_kind: OntologyPackKind,
    /// Non-empty; pinned upstream source releases.
    pub sources: Vec<OntologySource>,
    /// Non-empty; Norn-owned terms.
    pub terms: Vec<OntologyTerm>,
    /// Non-empty; reviewed mappings from terms to external IRIs.
    pub mappings: Vec<OntologyMapping>,
    /// Non-empty; one closed promotion shape per active shaped term.
    pub shapes: Vec<OntologyShape>,
    /// Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "JsonObject")]
    pub extensions: Option<JsonObject>,
}

/// A pinned upstream source release of an ontology pack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OntologySource {
    /// In the lowercase `source.*` namespace, unique within the pack.
    pub source_id: String,
    /// A strict immutable version, dated-standard release, or content pin.
    pub release_id: String,
    /// `YYYY-MM-DD`.
    pub released_at: String,
    /// `YYYY-MM-DD`.
    pub retrieved_at: String,
    /// Absolute HTTPS URL.
    pub canonical_url: String,
    pub license: String,
    pub redistribution: SourceRedistribution,
    /// How the pack uses the source (norn#56 source manifest).
    pub import_mode: SourceImportMode,
    /// The importer that read the source. Required for `import` (checker
    /// rule); a reviewed hand mapping has none.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "SourceImporter")]
    pub importer: Option<SourceImporter>,
    /// Required (non-empty) for vendored sources. A source the pack imports
    /// or maps from is content-pinned: by these hashes or by a commit or
    /// hash in `releaseId` (checker rule).
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<OntologySourceFile>")]
    pub files: Option<Vec<OntologySourceFile>>,
}

/// Whether a source is only referenced or vendored into the repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceRedistribution {
    ReferenceOnly,
    Vendored,
}

/// How a pack uses one of its sources.
///
/// `import` takes content into the pack's own terms, so its licence must
/// permit redistribution. `map_only` only maps Norn terms to the source; no
/// source content enters the pack (the clean-room mode for copyleft and
/// API-terms sources). `study_only` informs review; no mapping may cite it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceImportMode {
    Import,
    MapOnly,
    StudyOnly,
}

/// The importer that read a source: an id and its strict version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceImporter {
    /// A lowercase dotted identifier (`norn.importers.frappe`).
    pub name: String,
    /// A strict semantic version.
    pub version: String,
}

/// A hash-pinned file of a source: a repository path for vendored files,
/// or the absolute HTTPS URL of the pinned bytes otherwise.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OntologySourceFile {
    pub path: String,
    /// 64 lowercase hexadecimal characters.
    pub sha256: String,
}

/// A Norn-owned ontology term.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OntologyTerm {
    /// An opaque lowercase `norn.*` identifier, unique within the pack.
    pub term_id: String,
    pub label: String,
    pub definition: String,
    pub term_kind: OntologyTermKind,
    pub status: OntologyTermStatus,
    pub semantic_authority: SemanticAuthority,
    /// Resolves within the pack to a compatible, acyclic parent.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub parent_term_id: Option<String>,
    /// Required exactly on `superseded` terms; names an active term.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub superseded_by: Option<String>,
    /// The active class term a `property` or `action` term belongs to
    /// (required on those, optional on `predicate`, absent on shaped kinds;
    /// checker rule).
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub domain_term_id: Option<String>,
}

/// What an ontology term denotes. `class`, `value_object` and
/// `concept_scheme_root` terms take one closed promotion shape; `property`,
/// `action` and `predicate` terms are vocabulary handles and take none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OntologyTermKind {
    Class,
    Property,
    ValueObject,
    ConceptSchemeRoot,
    /// A business operation on its domain class (posting an invoice).
    Action,
    /// A condition over canon state, such as an admission refusal.
    Predicate,
}

/// Lifecycle status of an ontology term.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OntologyTermStatus {
    Active,
    Deprecated,
    Superseded,
}

/// Ontology terms are semantic only: they never grant mutation authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SemanticAuthority {
    SemanticOnly,
}

/// A reviewed mapping from a Norn term to an external IRI of a pinned source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OntologyMapping {
    /// Unique within the pack.
    pub mapping_id: String,
    pub term_id: String,
    pub source_id: String,
    /// Absolute HTTPS IRI.
    pub external_iri: String,
    pub relation: MappingRelation,
    pub justification: String,
    /// Non-empty.
    pub evidence_refs: Vec<String>,
    /// 0 through 10000 (checker rule).
    pub confidence_basis_points: WholeNumber,
    pub reviewed_by: String,
    /// UTC RFC 3339.
    pub reviewed_at: String,
    /// Names a mapping of the same term and source in the pack.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub superseded_by_mapping_id: Option<String>,
    /// Who ratified the mapping: a non-empty string, required on
    /// `exact_match` mappings and optional on the other relations (checker
    /// rule).
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub ratified_by: Option<String>,
    /// When the mapping was ratified: a UTC RFC 3339 string, required on
    /// `exact_match` mappings and optional on the other relations (checker
    /// rule).
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub ratified_at: Option<String>,
}

/// SKOS-style mapping relations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MappingRelation {
    ExactMatch,
    CloseMatch,
    BroadMatch,
    NarrowMatch,
    RelatedMatch,
}

/// A closed promotion shape for one active term.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OntologyShape {
    /// Unique within the pack.
    pub shape_id: String,
    pub term_id: String,
    /// Must be `true` (checker rule).
    pub closed: bool,
    /// Non-empty.
    pub fields: Vec<OntologyShapeField>,
}

/// One field of an ontology shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OntologyShapeField {
    /// Unique within the shape.
    pub field_id: String,
    pub value_type: ShapeValueType,
    /// Required exactly on `term_ref` fields.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub target_term_id: Option<String>,
    pub min_count: WholeNumber,
    /// At least `minCount` (checker rule).
    pub max_count: WholeNumber,
}

/// Value types of an ontology shape field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShapeValueType {
    String,
    Boolean,
    Integer,
    Decimal,
    DateTime,
    Iri,
    TermRef,
    ExternalIdentifier,
    CategoryRef,
}

/// The only `packKind` literal of a link pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OntologyLinkKind {
    #[default]
    Link,
}

/// A link pack: checked correspondences from the terms of one ontology pack
/// (`fromPack`) to the terms of another (`toPack`). Every active term of the
/// source pack is accounted for, by a correspondence or a residual
/// (registry rule).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OntologyLinkRoot {
    /// In the opaque `norn.link.*` namespace (checker rule).
    pub pack_id: String,
    pub pack_version: IrVersion01,
    pub pack_kind: OntologyLinkKind,
    /// The pack whose terms are mapped.
    pub from_pack: LinkedPack,
    /// The pack the terms map into.
    pub to_pack: LinkedPack,
    /// Non-empty.
    pub correspondences: Vec<TermCorrespondence>,
    /// Source terms with no correspondence, and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub residuals: Vec<LinkResidual>,
    /// Reserved extension slots keyed by `<name>/<semver>`; `null` is rejected.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "JsonObject")]
    pub extensions: Option<JsonObject>,
}

/// One linked pack, pinned by its artifact id and exact artifact version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkedPack {
    pub pack_id: String,
    pub version: String,
}

/// One checked correspondence from a source-pack term to target-pack terms.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TermCorrespondence {
    /// Unique within the link.
    pub correspondence_id: String,
    /// An active term of `fromPack`.
    pub from_term_id: String,
    pub relation: CorrespondenceRelation,
    /// Active terms of `toPack`: exactly one, or one or more for `derived`.
    pub to_term_ids: Vec<String>,
    pub justification: String,
    /// Non-empty; at least one names a mapped source of `fromPack`'s
    /// manifest (`source.*`), the others are absolute HTTPS IRIs.
    pub evidence_refs: Vec<String>,
    /// 0 through 10000 (checker rule).
    pub confidence_basis_points: WholeNumber,
    pub reviewed_by: String,
    /// UTC RFC 3339.
    pub reviewed_at: String,
    /// The `mapping` artifact that executes a `derived` correspondence, when
    /// one exists. The correspondence is semantic either way.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub transform_ref: Option<String>,
    /// The ruling that settled a divergence this correspondence resolves.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub ruling_ref: Option<String>,
}

/// How a source term relates to its target terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CorrespondenceRelation {
    /// Same meaning and extension.
    Equivalent,
    /// Every instance of the source term is an instance of the target term.
    SubsumedBy,
    /// Every instance of the target term is an instance of the source term.
    Subsumes,
    /// The source term's value is a function of the target terms.
    Derived,
}

/// A source term the link does not map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkResidual {
    /// An active term of `fromPack`.
    pub term_id: String,
    pub reason: ResidualReason,
    pub note: String,
}

/// Why a source term has no correspondence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResidualReason {
    /// Detail specific to the source system; the canon drops it.
    SystemSpecific,
    /// The target lacks a term for it; the canon should grow one.
    CanonGap,
    /// Source behaviour that breaks a target law (editing posted data in
    /// place). The law holds; the link flags the behaviour and never maps it.
    NonConforming,
}
