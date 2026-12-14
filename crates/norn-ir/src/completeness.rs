//! Offline completeness v1. All references come from an authorized projection.
//! A probe is a trusted comparison input, never a proof of read authority.

use schemars::{JsonSchema, Schema, schema_for};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Synthetic,
    Live,
}

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum Grade {
    CheckedProof,
    ExhaustiveFinite,
    Bounded,
    Structural,
    RuntimeEnforced,
    Sampled,
    Unknown,
}

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Applicability {
    Applicable,
    Excluded,
    Unknown,
}

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Analysis {
    TransactionEffect,
    Compensation,
    Decision,
    Attribution,
    Measurement,
    Interval,
    CapabilityGap,
}

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Present,
    Absent,
    Unknown,
}

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum BindingStatus {
    Complete,
    Partial,
    Unresolved,
}

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Cardinality {
    ExactlyOne,
    AtLeastOne,
}

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Satisfied,
    NotTriggered,
    MissingEvidence,
    Counterexample,
    ProvenAbsence,
    Excluded,
}

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Matched,
    NoTrigger,
    IncompleteWindow,
    UnlinkedEffect,
    KeyMismatch,
    DuplicateCommit,
    OutstandingPastDeadline,
    CompleteWindow,
    UnsupportedTransition,
    UnknownApplicability,
    OutOfScope,
    UnresolvedBinding,
    UnknownCapability,
}

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Original,
    Decision,
    Point,
    Collector,
    Outstanding,
}

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SchemaVersion {
    #[serde(rename = "norn.completeness/1")]
    V1,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Pins {
    pub profile_revision: String,
    pub binding_revision: String,
    pub definition_revision: String,
    pub scope_ref: String,
    pub run_ref: String,
    pub window_ref: String,
    pub origin: Origin,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Source {
    pub locator: String,
    pub revision: String,
    pub license: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Assertion {
    pub requirement_id: String,
    pub assertion_id: String,
    pub source: Source,
    pub applicability: Applicability,
    pub rationale: String,
    pub analysis: Analysis,
    pub trigger: String,
    pub effect: String,
    pub keys: BTreeSet<String>,
    pub cardinality: Cardinality,
    pub sources: BTreeSet<String>,
    pub deadline_commit: u64,
    pub remediation: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Binding {
    pub requirement_id: String,
    pub assertion_id: String,
    pub implementation_ids: BTreeSet<String>,
    pub missing_bindings: BTreeSet<String>,
    pub path_refs: BTreeSet<String>,
    pub guard_refs: BTreeSet<String>,
    pub policy_refs: BTreeSet<String>,
    pub opaque_edges: BTreeSet<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_transition_ref: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Observation {
    pub action: String,
    pub instance_ref: String,
    pub kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_ref: Option<String>,
    pub commit_ref: String,
    pub commit_seq: u64,
    pub version_refs: BTreeSet<String>,
    pub keys: Keys,
    pub grade: Grade,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Coverage {
    pub requirement_id: String,
    pub assertion_id: String,
    pub kind: Kind,
    pub causal_links_complete: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Window {
    pub coverage: Vec<Coverage>,
    pub first_commit: u64,
    pub through_commit: u64,
    pub sources: BTreeSet<String>,
    pub gap_free: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Batch {
    pub pins: Pins,
    pub observations: Vec<Observation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<Window>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Probe {
    pub pins: Pins,
    pub first_commit: u64,
    pub assertions: Vec<Assertion>,
    pub bindings: Vec<Binding>,
    pub evidence: Vec<Batch>,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Citation {
    #[serde(rename = "ref")]
    pub reference: String,
    pub origin: Origin,
    pub grade: Grade,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Finding {
    pub requirement_id: String,
    pub assertion_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_ref: Option<String>,
    pub analysis: Analysis,
    pub implementation_ids: BTreeSet<String>,
    pub binding_status: BindingStatus,
    pub missing_bindings: BTreeSet<String>,
    pub capability: Capability,
    pub verdict: Verdict,
    pub reason: Reason,
    pub evidence: BTreeSet<Citation>,
    pub remediation: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Report {
    pub schema: SchemaVersion,
    pub profile_revision: String,
    pub definition_revision: String,
    pub binding_revision: String,
    pub scope_ref: String,
    pub run_ref: String,
    pub window_ref: String,
    pub origin: Origin,
    pub applicable_assertions: u64,
    pub findings: Vec<Finding>,
}

/// A client surface whose projection can be compared at a reviewed revision.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum ClientSurface {
    Cli,
    Hosted,
    Web,
    Native,
}

/// Expected authorization outcome for one client exercise.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum AccessExpectation {
    Allowed,
    Denied,
}

/// Evidence returned by a client adapter. An untested surface carries no parity credit.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum ClientOutcome {
    Projection(Report),
    /// Authorized batches for replay under the shared probe and policy.
    Evidence(Vec<Batch>),
    DeniedRead {
        citation: Citation,
        pins: Pins,
    },
    Untested,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClientExercise {
    pub surface: ClientSurface,
    pub expected_access: AccessExpectation,
    pub outcome: ClientOutcome,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum ParityVerdict {
    Match,
    Mismatch,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClientParity {
    pub surface: ClientSurface,
    pub verdict: ParityVerdict,
    pub evidence_count: u64,
    pub evidence_grades: BTreeSet<Grade>,
}

/// A reviewed separation of duties between trigger and effect principals.
/// Keys identify normalized, equally scoped principal references in the projection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActorSeparation {
    pub requirement_id: String,
    pub assertion_id: String,
    pub trigger_actor_key: String,
    pub effect_actor_key: String,
}

/// Require one specific decision before the effect on the same trigger.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecisionGate {
    pub requirement_id: String,
    pub decision_assertion: String,
    pub effect_assertion: String,
    pub required_keys: Keys,
}

/// Additional obligations supplied alongside the reviewed binding.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComparisonPolicy {
    pub binding_revision: String,
    pub separations: Vec<ActorSeparation>,
    pub decisions: Vec<DecisionGate>,
}

/// Reviewed reference inputs and independently authorized client observations.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientComparison {
    pub probe: Probe,
    pub exercises: Vec<ClientExercise>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<ComparisonPolicy>,
}

/// Keep the reference visible even when all clients agree with a counterexample.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientReport {
    pub reference: Report,
    pub clients: Vec<ClientParity>,
}

/// Reviewed mapping for one side of an owned-row business effect. The parent
/// identity comes from the source of the committed link. Row properties are
/// looked up at the producing version, never supplied by the scenario caller.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RowMapping {
    pub parent_type: String,
    pub link: String,
    pub row_type: String,
    pub parent_role: String,
    pub properties: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RowPair {
    pub trigger: RowMapping,
    pub effect: RowMapping,
}

/// Decode an authorized projection without losing duplicate business keys.
/// Validate the JSON first, then deserialize the original spelling of every value.
///
/// # Errors
/// Returns an error for duplicate or canonically equivalent keys, malformed
/// JSON or a value outside the requested evidence contract.
pub fn decode_evidence<T: serde::de::DeserializeOwned>(input: &str) -> Result<T, String> {
    norn_canonical::parse_json(input).map_err(|error| error.to_string())?;
    serde_json::from_str(input).map_err(|error| error.to_string())
}

/// Reviewed semantic roles mapped to opaque identities or exact normalized values.
pub type Keys = BTreeMap<String, String>;

/// Feature unification can enable `serde_json/preserve_order`. Keep schemars'
/// root keyword order and canonicalize every nested property map.
fn stable_schema(mut schema: Schema) -> Schema {
    if let Some(fields) = schema.as_object_mut() {
        for value in fields.values_mut() {
            value.sort_all_objects();
        }
    }
    schema
}

#[must_use]
pub fn probe_schema() -> Schema {
    stable_schema(schema_for!(Probe))
}

#[must_use]
pub fn report_schema() -> Schema {
    stable_schema(schema_for!(Report))
}
