//! Scoped temporal declarations over the existing ZEN profile. No evaluator or proof engine.
/// Exact identity records consumed by checker-owned Challenge binding.
pub mod evidence;
/// Backend-neutral finite relations produced from admitted declarations.
pub mod finite;
/// Typed presentation of actual law guarantees and explicit missing evidence.
pub mod guarantees;
/// Translation-preservation goals and their proof status.
pub mod translation;

use crate::members::present_non_null;
use crate::{IrVersion01, ProvenanceSource};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// LAW-INSTANCE-CONTRACT-1: an application of a law retains its original
/// identity, concrete subject, attachment and complete origin paths.
/// This projection is not a new law or evidence of preservation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EffectiveLawInstance {
    /// Original law artifact/version and stable law member ID.
    pub law: crate::definition_catalog::MemberRef,
    /// Norn1 identity of the unchanged law artifact.
    pub law_digest: String,
    /// Concrete implementing type, independently pinned.
    pub subject: crate::definition_catalog::MemberRef,
    /// Norn1 identity of that concrete type artifact.
    pub subject_digest: String,
    /// Declared governing boundary, including retained pack/app attachments.
    pub attachment: LawRoot,
    /// Original governed concept/interface/container identity.
    pub origin: crate::definition_catalog::MemberRef,
    /// Every inheritance, containment or mapping path; a diamond retains all.
    pub paths: Vec<Vec<crate::definition_catalog::MemberRef>>,
    /// LAW-CONTAINED-PATH-1: exact instance paths; empty outside retained pack/app scope.
    pub instance_paths: Vec<Vec<crate::PackInstanceRef>>,
    /// Explicit typed member substitutions; no rewritten child LawIR.
    pub bindings: std::collections::BTreeMap<String, crate::definition_catalog::MemberRef>,
}

/// Published contract for separately projected effective law instances.
#[must_use]
pub fn effective_law_instance_schema() -> schemars::Schema {
    schemars::schema_for!(EffectiveLawInstance)
}

/// One protected law; its predicates use the subject's `self` environment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LawIR {
    /// Wire format version.
    pub law_version: IrVersion01,
    /// Stable identity, preserved by all authoring faces.
    pub id: String,
    /// Principal or registry owner of changes to this law.
    pub owner: String,
    /// Reporting severity, independent of proof status.
    pub severity: LawSeverity,
    /// Reviewed explanation.
    pub rationale: String,
    /// Source and interpretation provenance.
    pub provenance: LawProvenance,
    /// Applicability, independent of the artifact's authorization scope.
    pub scope: LawScope,
    /// Exact ontology object type whose record is bound as `self`.
    pub subject: String,
    /// Optional pointwise activation predicate (not an edge trigger).
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "crate::v2::core::CoreProgram")]
    pub condition: Option<crate::v2::core::CoreProgram>,
    /// Admitted temporal wrapper.
    pub modality: LawModality,
    /// Optional progress bound.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "LawTiming")]
    pub timing: Option<LawTiming>,
    /// Predicate or exact ontology-bound behavior/invariant identity.
    pub response: LawResponse,
    /// The law owner's declared exception tree. Omitted when empty, and an
    /// explicit `[]` is refused, so a law without exceptions has exactly one
    /// encoding and keeps its canonical bytes and pin.
    #[serde(
        default,
        deserialize_with = "nonempty_exceptions",
        skip_serializing_if = "Vec::is_empty"
    )]
    #[schemars(length(min = 1))]
    pub exceptions: Vec<LawException>,
    /// Optional effective-dated `Norn.setting` bindings exposed as `settings.<alias>`.
    /// Omitted when empty so laws without settings keep their canonical bytes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<LawSettingBinding>,
}

/// How a governing law selects the effective instant for a bound `Norn.setting`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LawEffectiveAt {
    /// Read a required stored `Date` or `Timestamp` property from `self`.
    Property {
        /// Property name on `self`.
        property: String,
    },
}

/// One effective-dated `Norn.setting` binding exposed as `settings.<alias>`
/// inside a governing law's predicates and exceptions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LawSettingBinding {
    /// Local identifier bound under `settings.<alias>`.
    pub alias: String,
    /// Stable setting key resolved via effective-dated parameter resolution.
    pub setting_key: String,
    /// Expected typed value kind of the resolved setting.
    pub value_type: crate::SettingValueType,
    /// Effective instant selector on the governed subject.
    pub effective_at: LawEffectiveAt,
    /// Explicit scope precedence order (highest precedence first).
    #[serde(
        deserialize_with = "crate::rule::parameter_scopes",
        serialize_with = "crate::rule::parameter_scopes_wire"
    )]
    #[schemars(schema_with = "crate::rule::parameter_scopes_schema")]
    pub precedence: Vec<crate::ScopeRef>,
}

/// One declared exception. When its condition holds and no exception that
/// overrides it applies, the node it overrides does not apply. It has no other
/// consequence: lifting is its only effect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LawException {
    /// Stable identity, unique within the tree and distinct from the law id.
    pub id: String,
    /// The law's own id, or the id of another exception in the same tree.
    pub overrides: String,
    /// Total Boolean Core program over the law subject's `self` environment.
    pub condition: crate::v2::core::CoreProgram,
    /// Reviewed explanation.
    pub rationale: String,
    /// Source location of the declaration.
    pub source: crate::deontic::RuleSourceSpan,
}

fn nonempty_exceptions<'de, D>(deserializer: D) -> Result<Vec<LawException>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let exceptions = Vec::<LawException>::deserialize(deserializer)?;
    if exceptions.is_empty() {
        return Err(serde::de::Error::custom(
            "omit `exceptions` rather than declaring an empty list",
        ));
    }
    Ok(exceptions)
}

/// Applicability of a law. All filters are conjunctive; type lists denote a union.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LawScope {
    /// Company/app/cell/entity scope identity; no implicit global default.
    pub root: LawRoot,
    /// Nonempty exact type names, including the subject or its ancestors.
    pub object_types: Vec<String>,
    /// Optional lifecycle-state filter.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lifecycle_states: Vec<LawStateScope>,
    /// Commitment registry object types, not a new process primitive.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commitments: Vec<String>,
}

/// Named application boundary; authorization still comes from the envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    content = "id",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum LawRoot {
    /// Organization/company boundary.
    Company(String),
    /// Application boundary.
    App(String),
    /// Cell ownership root.
    Cell(String),
    /// Exact entity type boundary.
    Entity(String),
    /// Exact retained composition-pack boundary.
    Pack(String),
}

/// One lifecycle-state selector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LawStateScope {
    /// Exact object type name.
    pub object_type: String,
    /// Lifecycle property identity.
    pub property: String,
    /// Nonempty admitted state names.
    pub states: Vec<String>,
}

/// Scoped temporal vocabulary; nested temporal operators have no wire representation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LawModality {
    /// Response holds at every applicable point.
    Always {},
    /// Response holds at no applicable point.
    Never {},
    /// Response must occur in the future; fairness belongs to a later verifier.
    Eventually {},
    /// Strong until: response holds until the Boolean stop predicate occurs.
    Until {
        /// Typed total Boolean Core stop predicate over the subject's `self` environment.
        predicate: crate::v2::core::CoreProgram,
    },
}

/// Progress timing. Exact milliseconds are decimal text, avoiding JS number rounding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LawTiming {
    /// Relative elapsed duration from activation.
    Within {
        /// Positive canonical unsigned milliseconds, bounded by u64.
        millis: String,
    },
    /// Absolute deadline stored on the subject record.
    BeforeDeadline {
        /// Exact timestamp property identity.
        property: String,
    },
}

/// Response slots resolve to existing ontology definitions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum LawResponse {
    /// Boolean state predicate.
    Predicate {
        /// Typed total Boolean Core program over the subject's `self` environment.
        expression: crate::v2::core::CoreProgram,
    },
    /// Existing invariant, never a second expression copy.
    Invariant {
        /// Effective owner object type.
        object_type: String,
        /// Stable invariant member id.
        invariant_id: String,
    },
    /// Exact ActionIR artifact identity.
    Action {
        /// Artifact id, resolved through a pinned dependency.
        artifact_id: String,
    },
    /// Existing lifecycle transition.
    Transition {
        /// Exact object type.
        object_type: String,
        /// Lifecycle property.
        property: String,
        /// Transition member id.
        transition_id: String,
    },
    /// TRANSLATION-PRESERVES-1: the subject is the source contract, the law's
    /// condition is admission, and `self` in each assignment is the source record.
    TranslationPreserves {
        /// Exact target object type, the target contract.
        target_type: String,
        /// Total executable map from target property id to Core over the source snapshot.
        assignments: std::collections::BTreeMap<String, crate::v2::core::CoreProgram>,
        /// The named observation this law protects.
        observation: Box<translation::TranslationObservation>,
    },
}

/// User-facing reporting severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LawSeverity {
    /// Violations require attention.
    Error,
    /// Advisory law.
    Warning,
}

/// Reviewed law provenance; optional members are absent rather than synthesized nulls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LawProvenance {
    /// Existing source taxonomy.
    pub source: ProvenanceSource,
    /// Original source path or reviewed source document.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub source_path: Option<String>,
    /// Reviewing/authoring principal.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub actor_id: Option<String>,
    /// Source timestamp, never read from a clock by this library.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub created_at: Option<String>,
}
