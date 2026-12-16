#![doc = " The Function invocation, receipt, and relevant-state dependency contracts."]

use std::collections::BTreeMap;

use norn_canonical::CanonicalJsonError;
use schemars::{JsonSchema, Schema, schema_for};
use serde::{Deserialize, Serialize};

use crate::runtime::{RuntimeObject, RuntimeValue};

#[doc = " Domain separator of [`FunctionInvocation::content_digest`]."]
pub const INVOCATION_DOMAIN: &[u8] = b"norn.function/invocation/v1\0";
#[doc = " Domain separator of [`FunctionInvocation::input_identity`]."]
pub const INPUT_IDENTITY_DOMAIN: &[u8] = b"norn.function/inputs/v1\0";
#[doc = " Domain separator of [`RelevantStateToken::digest`]."]
pub const DEPENDENCY_TOKEN_DOMAIN: &[u8] = b"norn.function/dependency-token/v1\0";
#[doc = " Domain separator of [`output_manifest_digest`]."]
pub const OUTPUT_MANIFEST_DOMAIN: &[u8] = b"norn.function/output-manifest/v1\0";
#[doc = " Domain separator of [`FunctionReceipt::result_identity`]."]
pub const RESULT_IDENTITY_DOMAIN: &[u8] = b"norn.function/result/v1\0";
#[doc = " Domain separator of [`FunctionReceipt::content_digest`]."]
pub const RECEIPT_DOMAIN: &[u8] = b"norn.function/receipt/v1\0";

#[doc = " The pattern every [`Digest`] matches."]
pub const DIGEST_PATTERN: &str = "^sha256:[0-9a-f]{64}$";

#[doc = " The most canonical bytes a receipt's bounded summary may hold (32 KiB)."]
pub const MAX_RECEIPT_SUMMARY_BYTES: u64 = 32 * 1024;

#[doc = " A content digest, `sha256:<64 lower-case hex>`."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct Digest(#[schemars(regex(pattern = DIGEST_PATTERN))] pub String);

impl Digest {
    #[doc = " The digest of lower-case hex `hex`."]
    #[must_use]
    pub fn from_hex(hex: &str) -> Self {
        Self(format!("sha256:{hex}"))
    }

    #[doc = " Whether this is `sha256:` followed by exactly 64 lower-case hex digits."]
    #[must_use]
    pub fn is_well_formed(&self) -> bool {
        self.0.strip_prefix("sha256:").is_some_and(|hex| {
            hex.len() == 64
                && hex
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
    }

    #[doc = " The content digest of a JSON document."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " The text is not a Norn1 JSON document."]
    pub fn of_json_document(text: impl AsRef<[u8]>) -> Result<Self, CanonicalJsonError> {
        norn_canonical::HashProfile::Norn1
            .hash_json(text)
            .map(|hex| Self::from_hex(&hex))
    }

    #[doc = " The digest text."]
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Digest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn digest_of<T: Serialize + ?Sized>(
    domain: &[u8],
    value: &T,
) -> Result<Digest, CanonicalJsonError> {
    norn_canonical::domain_hash_hex(domain, value).map(|hex| Digest::from_hex(&hex))
}

#[doc = " One object pinned at an exact version (`0` pins absence: never written)."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FactPin {
    pub object_type: String,
    pub key: String,
    pub version: u64,
}

#[doc = " One member of a predicate's result set, with the version read."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemberPin {
    pub key: String,
    pub version: u64,
}

#[doc = " A versioned predicate token: the exact ordered membership of a declared predicate."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PredicatePin {
    pub object_type: String,
    pub predicate: String,
    pub members: Vec<MemberPin>,
}

#[doc = " A conservative relevant-collection epoch."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CollectionPin {
    pub object_type: String,
    pub epoch: u64,
}

#[doc = " The relevant-state dependency token a command pins at dispatch."]
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RelevantStateToken {
    pub facts: Vec<FactPin>,
    pub predicates: Vec<PredicatePin>,
    pub collections: Vec<CollectionPin>,
}

impl RelevantStateToken {
    #[doc = " Whether the token pins nothing."]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.facts.is_empty() && self.predicates.is_empty() && self.collections.is_empty()
    }

    #[doc = " The token digest."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A canonicalization failure."]
    pub fn digest(&self) -> Result<Digest, CanonicalJsonError> {
        digest_of(DEPENDENCY_TOKEN_DOMAIN, self)
    }
}

#[doc = " Whose authority the command runs under."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuthorityKind {
    Actor,
    Service,
}

#[doc = " The authority a command runs under."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Authority {
    pub kind: AuthorityKind,
    pub id: String,
}

#[doc = " The `Run` and request generation the command belongs to."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunRef {
    pub id: String,
    pub generation: u64,
}

#[doc = " One immutable input blob, by content."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BlobRef {
    pub digest: Digest,
    pub version: Option<String>,
    pub size_bytes: u64,
}

#[doc = " Where an accepted result is written, and the owner version expected."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Destination {
    pub object_type: String,
    pub key: String,
    pub expected_owner_version: u64,
}

#[doc = " Retry and cost ceilings."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RetryCeiling {
    pub max_attempts: u32,
    pub max_cost_units: u64,
}

#[doc = " The cancellation/fencing identity."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Fencing {
    pub token: String,
    pub cancellation_generation: u64,
}

#[doc = " The command's declared freshness policy."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FreshnessMode {
    RelevantState,
    DestinationCas,
    AppendOnly,
}

#[doc = " The invocation command."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FunctionInvocation {
    pub tenant: String,
    pub world: String,
    pub authority: Authority,
    pub command_id: String,
    pub run: RunRef,
    pub manifest: Digest,
    pub inputs: BTreeMap<String, RuntimeValue>,
    pub blobs: BTreeMap<String, BlobRef>,
    pub provenance_commit: u64,
    pub dependency: RelevantStateToken,
    pub freshness: FreshnessMode,
    pub destination: Option<Destination>,
    pub deadline_millis: u64,
    pub retry: RetryCeiling,
    pub fencing: Fencing,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InputIdentityDoc<'a> {
    inputs: &'a BTreeMap<String, RuntimeValue>,
    blobs: BTreeMap<&'a str, &'a Digest>,
}

impl FunctionInvocation {
    #[doc = " The command digest: the identity a receipt binds to (its dispatch)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A canonicalization failure."]
    pub fn content_digest(&self) -> Result<Digest, CanonicalJsonError> {
        digest_of(INVOCATION_DOMAIN, self)
    }

    fn blob_digests(&self) -> BTreeMap<&str, &Digest> {
        self.blobs
            .iter()
            .map(|(name, blob)| (name.as_str(), &blob.digest))
            .collect()
    }

    #[doc = " The immutable-input identity: scalar inputs and blob content digests."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A canonicalization failure."]
    pub fn input_identity(&self) -> Result<Digest, CanonicalJsonError> {
        digest_of(
            INPUT_IDENTITY_DOMAIN,
            &InputIdentityDoc {
                inputs: &self.inputs,
                blobs: self.blob_digests(),
            },
        )
    }
}

#[doc = " One output object, by content."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputRef {
    pub name: String,
    pub digest: Digest,
    pub size_bytes: u64,
}

#[doc = " A successful result."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SuccessOutcome {
    pub output_manifest: Digest,
    pub outputs: Vec<OutputRef>,
    pub summary: RuntimeObject,
}

#[doc = " A typed failure, by the error schema."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FailureOutcome {
    pub code: String,
    pub detail: RuntimeObject,
}

#[doc = " Which bound stopped the attempt."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExhaustedResource {
    Cpu,
    Memory,
    Output,
    Wall,
}

#[doc = " The typed outcome of one attempt."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FunctionOutcome {
    Success(SuccessOutcome),
    Failure(FailureOutcome),
    ResourceExhausted { resource: ExhaustedResource },
    DeadlineExceeded {},
    Cancelled {},
}

#[doc = " Where and how the attempt ran."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutionProvenance {
    pub executor: String,
    pub placement: String,
    pub runtime: Digest,
}

#[doc = " Measured resource use. Metrics, never part of the result identity."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceUse {
    pub cpu_millis: u64,
    pub wall_millis: u64,
    pub peak_memory_bytes: u64,
    pub output_bytes: u64,
    pub fuel: Option<u64>,
}

#[doc = " Whether the result came from the action cache."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum CacheOrigin {
    Miss {},
    Hit { action_key: Digest },
}

#[doc = " The result receipt."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FunctionReceipt {
    pub command_id: String,
    pub run: RunRef,
    pub attempt: u32,
    pub dispatch: Digest,
    pub manifest: Digest,
    pub execution_profile: Digest,
    pub input_identity: Digest,
    pub dependency_token: Digest,
    pub outcome: FunctionOutcome,
    pub provenance: ExecutionProvenance,
    pub resources: ResourceUse,
    pub cache: CacheOrigin,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OutputManifestDoc<'a> {
    outputs: &'a [OutputRef],
    summary: &'a RuntimeObject,
}

#[doc = " The output-manifest digest of a success: its outputs and summary."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " A canonicalization failure."]
pub fn output_manifest_digest(
    outputs: &[OutputRef],
    summary: &RuntimeObject,
) -> Result<Digest, CanonicalJsonError> {
    digest_of(
        OUTPUT_MANIFEST_DOMAIN,
        &OutputManifestDoc { outputs, summary },
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ResultIdentityDoc<'a> {
    command_id: &'a str,
    run: &'a RunRef,
    manifest: &'a Digest,
    execution_profile: &'a Digest,
    input_identity: &'a Digest,
    dependency_token: &'a Digest,
    outcome: &'a FunctionOutcome,
}

impl FunctionReceipt {
    #[doc = " The whole receipt's digest, as ledgered."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A canonicalization failure."]
    pub fn content_digest(&self) -> Result<Digest, CanonicalJsonError> {
        digest_of(RECEIPT_DOMAIN, self)
    }

    #[doc = " The deterministic result identity."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A canonicalization failure."]
    pub fn result_identity(&self) -> Result<Digest, CanonicalJsonError> {
        digest_of(
            RESULT_IDENTITY_DOMAIN,
            &ResultIdentityDoc {
                command_id: &self.command_id,
                run: &self.run,
                manifest: &self.manifest,
                execution_profile: &self.execution_profile,
                input_identity: &self.input_identity,
                dependency_token: &self.dependency_token,
                outcome: &self.outcome,
            },
        )
    }
}

#[doc = " The published JSON Schema of [`FunctionInvocation`]."]
#[must_use]
pub fn function_invocation_schema() -> Schema {
    schema_for!(FunctionInvocation)
}

#[doc = " The published JSON Schema of [`FunctionReceipt`]."]
#[must_use]
pub fn function_receipt_schema() -> Schema {
    schema_for!(FunctionReceipt)
}
