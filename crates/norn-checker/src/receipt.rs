#![doc = " Content-addressed checker receipt (`norn-checker/receipt@2..4`)."]

use std::collections::{BTreeMap, BTreeSet};

use norn_canonical::{CanonicalJsonError, HashProfile, JsonValue};
use norn_ir::identifier_limits::HISTORICAL_IDENTIFIER_PROFILE;
pub use norn_ir::identifier_limits::IDENTIFIER_ADMISSION_PROFILE;
use norn_ir::{
    ArtifactEnvelope, DiagnosticRemediation, DiagnosticSeverity, LimitProfileRef, PropertyTypeName,
    ResourceLimitProfile, RuntimeValue,
};

use crate::entity_artifacts::EntityArtifactSetContext;
use crate::{Diagnostic, DiagnosticCode, diagnostics_to_json};

mod stored;
mod verified;
use stored::{StoredProfileRef, StoredReceipt, StoredReceiptExtensions};
pub use verified::{SetCheck, check_artifact_set_with_verified_receipt_by};

pub mod codes {
    pub const ENVIRONMENT_UNDERIVABLE: &str = "artifact_set.expression.environment_underivable";
}

pub const RECEIPT_FORMAT: &str = "norn-checker/receipt@2";
pub const FLOW_SOURCE_MAP_RECEIPT_FORMAT: &str = "norn-checker/receipt@3";
pub const LAW_ENROLLMENT_RECEIPT_FORMAT: &str = "norn-checker/receipt@4";
const LEGACY_RECEIPT_FORMAT: &str = "norn-checker/receipt@1";
pub const CHECKER_NAME: &str = "norn-checker";
pub const CHECKER_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const EXPR_PROFILE: &str = "norn-core/v2";
pub const RECEIPT_HASH_PROFILE: HashProfile = HashProfile::Norn1;
pub const CURRENT_SETTING_VERSION: &str = "0.1";

#[doc = " Legacy type-environment commitment reference retained for receipt wire compatibility."]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TypeEnvRef {
    pub id: String,
    pub version: u32,
    pub sha256: String,
}

const HISTORIC_ADMISSION_PROFILES: &[(&str, &str)] = &[
    ("0.1.0", "norn-zen/3"),
    ("0.1.0", "norn-zen/4"),
    ("0.1.0", "norn-zen/5"),
    ("0.2.0", "norn-zen/6"),
    ("0.2.0", "norn-zen/7"),
];
const LEGACY_INLINE_LAYOUT_CHECKER_VERSION: &str = "0.1.0";
const IDENTIFIER_LIMIT_DIAGNOSTIC: &str = crate::codes::IDENTIFIER_TOO_LONG;

#[doc = " Checker/profile identity attested by a verified admission receipt."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptVersion {
    receipt_format: String,
    checker_version: String,
    expr_profile: String,
    identifier_profile: String,
    artifact_set: ArtifactSetRef,
    semantic_artifact_set: ArtifactSetRef,
}

impl ReceiptVersion {
    #[must_use]
    pub fn checker_version(&self) -> &str {
        &self.checker_version
    }

    #[must_use]
    pub fn expr_profile(&self) -> &str {
        &self.expr_profile
    }

    #[must_use]
    pub fn receipt_format(&self) -> &str {
        &self.receipt_format
    }

    #[must_use]
    pub fn identifier_profile(&self) -> &str {
        &self.identifier_profile
    }
}

#[doc = " Content-addressed identity of one artifact envelope."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ArtifactRef {
    pub artifact_id: String,
    pub version: String,
    pub sha256: String,
}

#[doc = " Content-addressed identity of candidates checked against an installed base."]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ArtifactSetRef {
    pub artifacts: Vec<ArtifactRef>,
    pub base: Vec<ArtifactRef>,
    pub sha256: String,
}

#[doc = " Digest of a check's findings."]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DiagnosticsDigest {
    pub count: u64,
    pub errors: u64,
    pub sha256: String,
}

#[doc = " Canonical receipt of one artifact-set check."]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CheckReceipt {
    pub checker: String,
    pub checker_version: String,
    pub artifact_set: ArtifactSetRef,
    pub limit_profile: LimitProfileRef,
    pub expr_profile: String,
    pub identifier_profile: String,
    pub type_env: Option<TypeEnvRef>,
    pub diagnostics: DiagnosticsDigest,
    pub admitted: bool,
}

#[doc = " Findings and canonical receipt of one artifact-set check."]
#[derive(Debug, Clone, PartialEq)]
pub struct CheckedArtifactSet {
    pub diagnostics: Vec<Diagnostic>,
    pub receipt: CheckReceipt,
}

#[doc = " Why a receipt could not be issued or verified."]
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReceiptError {
    Unserializable {
        artifact_id: String,
        detail: String,
    },
    Canonical(CanonicalJsonError),
    InvalidStoredReceipt {
        detail: String,
    },
    UnsupportedReceiptVersion {
        checker_version: String,
        expr_profile: String,
    },
    ReceiptHashMismatch {
        expected: String,
        actual: String,
    },
}

impl std::fmt::Display for ReceiptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unserializable {
                artifact_id,
                detail,
            } => write!(f, "artifact {artifact_id:?} does not serialize: {detail}"),
            Self::Canonical(error) => write!(f, "not Norn1 canonical JSON: {error}"),
            Self::InvalidStoredReceipt { detail } => {
                write!(f, "invalid stored admission receipt: {detail}")
            }
            Self::UnsupportedReceiptVersion {
                checker_version,
                expr_profile,
            } => write!(
                f,
                "unsupported admission receipt checker {checker_version:?} with expression profile {expr_profile:?}"
            ),
            Self::ReceiptHashMismatch { expected, actual } => write!(
                f,
                "stored admission receipt hash mismatch: expected {expected}, got {actual}"
            ),
        }
    }
}

impl std::error::Error for ReceiptError {}

impl From<CanonicalJsonError> for ReceiptError {
    fn from(error: CanonicalJsonError) -> Self {
        Self::Canonical(error)
    }
}

#[doc = " Retained candidate and base sources prepared for receipt issuance."]
#[derive(Debug, Clone)]
pub struct ReceiptSources {
    artifacts: Vec<ArtifactEnvelope>,
    base: Vec<ArtifactEnvelope>,
    identity: ArtifactSetRef,
    source_spans: BTreeMap<String, crate::SourceSpan>,
}

impl ReceiptSources {
    #[doc = " Prepare candidate and base sources for receipt issuance."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Refuses undecodable sources or values outside Norn1."]
    pub fn new(artifacts: &[RuntimeValue], base: &[RuntimeValue]) -> Result<Self, ReceiptError> {
        let decode = |sources: &[RuntimeValue]| {
            sources
                .iter()
                .map(norn_ir::runtime::decode)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|errors| invalid_receipt(format!("{errors:?}")))
        };
        let source_spans = artifacts
            .iter()
            .filter_map(crate::expression_diagnostics::runtime_source_span)
            .collect();
        let artifacts = decode(artifacts)?;
        let base = decode(base)?;
        let identity = ArtifactSetRef::of(&artifacts, &base)?;
        Ok(Self {
            artifacts,
            base,
            identity,
            source_spans,
        })
    }

    #[doc = " Prepare receipt sources from already-decoded candidate and base envelopes"]
    #[doc = " alongside pre-extracted expression source spans, avoiding duplicate decode passes."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Refuses envelopes whose canonical identity cannot be hashed under Norn1."]
    pub fn from_decoded(
        artifacts: Vec<ArtifactEnvelope>,
        base: Vec<ArtifactEnvelope>,
        source_spans: BTreeMap<String, crate::SourceSpan>,
    ) -> Result<Self, ReceiptError> {
        let identity = ArtifactSetRef::of(&artifacts, &base)?;
        Ok(Self {
            artifacts,
            base,
            identity,
            source_spans,
        })
    }

    #[must_use]
    pub fn artifacts(&self) -> &[ArtifactEnvelope] {
        &self.artifacts
    }

    #[must_use]
    pub fn base(&self) -> &[ArtifactEnvelope] {
        &self.base
    }

    #[must_use]
    pub const fn identity(&self) -> &ArtifactSetRef {
        &self.identity
    }

    #[doc = " Validate that `context.base` matches `self.base` and return a bound context."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Fails if `context.base` differs from `self.base` or cannot be hashed."]
    pub fn validated_context<'a>(
        &'a self,
        context: &EntityArtifactSetContext<'a>,
    ) -> Result<EntityArtifactSetContext<'a>, ReceiptError> {
        if !std::ptr::eq(self.base.as_slice(), context.base)
            && self.base != context.base
            && self.identity.base != ArtifactSetRef::of(&[], context.base)?.base
        {
            return Err(invalid_receipt("receipt base/context mismatch"));
        }
        Ok(EntityArtifactSetContext {
            base: &self.base,
            ..*context
        })
    }
}

#[doc = " Check `artifacts` against `context` under `limits` and issue a [`CheckReceipt`]."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`ReceiptError`] if hashing or canonical JSON serialization fails."]
pub fn check_artifact_set_with_receipt(
    artifacts: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
) -> Result<CheckedArtifactSet, ReceiptError> {
    let context = artifacts.validated_context(context)?;
    check_artifact_set_with_profile(ReceiptCheckRequest {
        artifacts: &artifacts.artifacts,
        context: &context,
        limits,
        artifact_set: artifacts.identity.clone(),
        identifier_profile: IDENTIFIER_ADMISSION_PROFILE,
        source_spans: Some(&artifacts.source_spans),
        retained: false,
        check: crate::check_artifact_set,
    })
}

#[doc = " Check retained sources directly and issue a [`CheckReceipt`]."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Check candidate sources with an admission receipt."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`ReceiptError`] on decode, canonicalization, or hashing failure."]
pub fn check_artifact_sources_with_receipt(
    artifacts: &[RuntimeValue],
    base: &[RuntimeValue],
    registry: &BTreeSet<PropertyTypeName>,
    tenant: Option<crate::TenantLayer<'_>>,
    limits: &ResourceLimitProfile,
) -> Result<CheckedArtifactSet, ReceiptError> {
    let sources = ReceiptSources::new(artifacts, base)?;
    let context = EntityArtifactSetContext {
        registry,
        base: &sources.base,
        tenant,
    };
    check_artifact_set_with_receipt(&sources, &context, limits)
}

#[doc = " Re-check definitions using the identifier profile attested by `version`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " As [`check_artifact_set_with_receipt`], or when `version` does not bind `artifacts`."]
pub fn check_artifact_set_with_verified_receipt(
    artifacts: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
    version: &ReceiptVersion,
) -> Result<CheckedArtifactSet, ReceiptError> {
    check_artifact_set_with_verified_receipt_by(
        artifacts,
        context,
        limits,
        version,
        crate::check_artifact_set,
    )
}

#[doc = " Check an install candidate, preserving a verified receipt's profile when unchanged."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " As [`check_artifact_set_with_receipt`]."]
pub fn check_artifact_set_for_install(
    artifacts: &ReceiptSources,
    context: &EntityArtifactSetContext<'_>,
    limits: &ResourceLimitProfile,
    verified_active: Option<&ReceiptVersion>,
) -> Result<CheckedArtifactSet, ReceiptError> {
    if let Some(version) = verified_active
        && artifacts.identity == version.semantic_artifact_set
    {
        return check_artifact_set_with_verified_receipt(artifacts, context, limits, version);
    }
    check_artifact_set_with_receipt(artifacts, context, limits)
}

struct ReceiptCheckRequest<'a> {
    artifacts: &'a [ArtifactEnvelope],
    context: &'a EntityArtifactSetContext<'a>,
    limits: &'a ResourceLimitProfile,
    artifact_set: ArtifactSetRef,
    identifier_profile: &'a str,
    source_spans: Option<&'a BTreeMap<String, crate::SourceSpan>>,
    retained: bool,
    check: SetCheck,
}

fn check_artifact_set_with_profile(
    req: ReceiptCheckRequest<'_>,
) -> Result<CheckedArtifactSet, ReceiptError> {
    let limit_profile = req.limits.reference()?;
    let mut diagnostics = (req.check)(req.artifacts, req.context);
    if let Some(spans) = req.source_spans {
        crate::expression_diagnostics::attach_source_spans(&mut diagnostics, spans);
    }
    if !req.retained {
        for artifact in req.artifacts {
            if matches!(
                &artifact.payload,
                norn_ir::ArtifactPayload::Setting(s)
                    if s.0.get("settingVersion")
                        != Some(&norn_ir::JsonValue::String(CURRENT_SETTING_VERSION.into()))
            ) {
                diagnostics.push(Diagnostic {
                    witness: None,
                    code: DiagnosticCode::new("setting.validation.invalid_payload"),
                    severity: DiagnosticSeverity::Error,
                    message: format!(
                        "new setting admissions require settingVersion {CURRENT_SETTING_VERSION}; retained value profiles require their verified receipt"
                    ),
                    span: None,
                    artifact_id: Some(artifact.artifact_id.clone()),
                    remediation: crate::RemediationHint::Suggested(
                        DiagnosticRemediation::FixDefinition,
                    ),
                });
            }
        }
    }
    if req.identifier_profile == HISTORICAL_IDENTIFIER_PROFILE {
        diagnostics.retain(|d| d.code.as_str() != IDENTIFIER_LIMIT_DIAGNOSTIC);
    } else if req.identifier_profile != IDENTIFIER_ADMISSION_PROFILE {
        return Err(invalid_receipt(format!(
            "unsupported identifier admission profile {:?}",
            req.identifier_profile
        )));
    }
    let admitted = !has_errors(&diagnostics);
    let receipt = CheckReceipt {
        checker: CHECKER_NAME.to_owned(),
        checker_version: CHECKER_VERSION.to_owned(),
        artifact_set: req.artifact_set,
        limit_profile,
        expr_profile: EXPR_PROFILE.to_owned(),
        identifier_profile: req.identifier_profile.to_owned(),
        type_env: None,
        diagnostics: DiagnosticsDigest::of(&diagnostics)?,
        admitted,
    };
    Ok(CheckedArtifactSet {
        diagnostics,
        receipt,
    })
}

#[doc = " Recompute the Norn1 content hash of a canonical admission receipt body."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Fails if `stored` is not valid Norn1 canonical JSON."]
pub fn admission_receipt_sha256(stored: &str) -> Result<String, ReceiptError> {
    let canonical = RECEIPT_HASH_PROFILE.canonicalize_json(stored.as_bytes())?;
    if canonical.as_slice() != stored.as_bytes() {
        return Err(invalid_receipt(
            "receipt body must be stored as Norn1 canonical JSON",
        ));
    }
    Ok(RECEIPT_HASH_PROFILE.hash_canonical_bytes(&canonical))
}

#[doc = " Verify a stored clean admission receipt against `artifacts`, `base`, and `limits`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Refuses malformed, tampered, unsupported, or mismatched receipts."]
pub fn verify_admission_receipt(
    stored: &str,
    expected_sha256: &str,
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    limits: &ResourceLimitProfile,
) -> Result<(), ReceiptError> {
    verify_receipt(stored, expected_sha256, artifacts, base, limits).map(drop)
}

#[doc = " Verify retained candidate and base sources against a stored receipt."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Refuses undecodable sources or invalid historical receipts."]
pub fn verify_admission_receipt_sources(
    stored: &str,
    expected_sha256: &str,
    artifacts: &[RuntimeValue],
    base: &[RuntimeValue],
    limits: &ResourceLimitProfile,
) -> Result<ReceiptVersion, ReceiptError> {
    let decode = |sources: &[RuntimeValue]| {
        sources
            .iter()
            .map(norn_ir::runtime::decode)
            .collect::<Result<Vec<ArtifactEnvelope>, _>>()
            .map_err(invalid_receipt)
    };
    verify_receipt(
        stored,
        expected_sha256,
        &decode(artifacts)?,
        &decode(base)?,
        limits,
    )
}

fn verify_receipt(
    stored: &str,
    expected_sha256: &str,
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    limits: &ResourceLimitProfile,
) -> Result<ReceiptVersion, ReceiptError> {
    let value: serde_json::Value = serde_json::from_str(stored)
        .map_err(|error| invalid_receipt(format!("receipt JSON is invalid: {error}")))?;
    let parsed = parse_stored_receipt(&value)?;
    let identifier_profile = retained_identifier_profile(&parsed)?;
    require_sha256(expected_sha256, "expected receipt hash")?;
    let actual_sha256 = admission_receipt_sha256(stored)?;
    if actual_sha256 != expected_sha256 {
        return Err(ReceiptError::ReceiptHashMismatch {
            expected: expected_sha256.to_owned(),
            actual: actual_sha256,
        });
    }
    if !parsed.admitted || parsed.diagnostics_errors != 0 {
        return Err(invalid_receipt(
            "receipt does not attest an admitted definition set with zero errors",
        ));
    }
    require_sha256(&parsed.diagnostics_sha256, "diagnostics hash")?;
    let semantic_artifact_set = ArtifactSetRef::of(artifacts, base)?;
    let receipt_artifact_set = if parsed.checker_version == LEGACY_INLINE_LAYOUT_CHECKER_VERSION {
        ArtifactSetRef::of_legacy(artifacts, base)?
    } else {
        semantic_artifact_set.clone()
    };
    if parsed.artifact_set != receipt_artifact_set {
        return Err(invalid_receipt(
            "receipt artifact-set identity does not match the persisted definitions",
        ));
    }
    let expected_limit = limits.reference()?;
    if !profile_ref_matches(
        &parsed.limit_profile,
        &expected_limit.id,
        expected_limit.version,
        &expected_limit.sha256,
    ) {
        return Err(invalid_receipt(
            "receipt resource-limit profile does not match the active profile",
        ));
    }
    let _ = &parsed.type_env;
    let _ = &parsed.extensions.law_enrollment;
    Ok(ReceiptVersion {
        receipt_format: parsed.format,
        checker_version: parsed.checker_version,
        expr_profile: parsed.expr_profile,
        identifier_profile,
        artifact_set: receipt_artifact_set,
        semantic_artifact_set,
    })
}

fn retained_identifier_profile(parsed: &StoredReceipt) -> Result<String, ReceiptError> {
    if !matches!(
        parsed.format.as_str(),
        RECEIPT_FORMAT
            | FLOW_SOURCE_MAP_RECEIPT_FORMAT
            | LAW_ENROLLMENT_RECEIPT_FORMAT
            | LEGACY_RECEIPT_FORMAT
    ) {
        return Err(invalid_receipt(format!(
            "unsupported receipt format {:?}",
            parsed.format
        )));
    }
    let historical = HISTORIC_ADMISSION_PROFILES.contains(&(
        parsed.checker_version.as_str(),
        parsed.expr_profile.as_str(),
    ));
    let supported = (parsed.checker_version == CHECKER_VERSION
        && parsed.expr_profile == EXPR_PROFILE)
        || historical;
    if !supported || (parsed.format == LEGACY_RECEIPT_FORMAT && !historical) {
        return Err(ReceiptError::UnsupportedReceiptVersion {
            checker_version: parsed.checker_version.clone(),
            expr_profile: parsed.expr_profile.clone(),
        });
    }
    let profile = if parsed.format == LEGACY_RECEIPT_FORMAT {
        HISTORICAL_IDENTIFIER_PROFILE.to_owned()
    } else {
        parsed
            .extensions
            .identifier_profile
            .clone()
            .ok_or_else(|| invalid_receipt("receipt identifierProfile is missing"))?
    };
    if profile != HISTORICAL_IDENTIFIER_PROFILE && profile != IDENTIFIER_ADMISSION_PROFILE {
        return Err(invalid_receipt(format!(
            "unsupported identifier admission profile {profile:?}"
        )));
    }
    Ok(profile)
}

#[doc = " Reconstruct the canonical body of a hash-only admission receipt if it matches current admission."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Fails on invalid hash or digest mismatch."]
pub fn recover_legacy_admission_receipt(
    expected_sha256: &str,
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    limits: &ResourceLimitProfile,
) -> Result<String, ReceiptError> {
    require_sha256(expected_sha256, "expected receipt hash")?;
    let empty_registry = BTreeSet::new();
    let context = EntityArtifactSetContext {
        registry: &empty_registry,
        base,
        tenant: None,
    };
    let checked = check_artifact_set_with_profile(ReceiptCheckRequest {
        artifacts,
        context: &context,
        limits,
        artifact_set: ArtifactSetRef::of(artifacts, base)?,
        identifier_profile: IDENTIFIER_ADMISSION_PROFILE,
        source_spans: None,
        retained: false,
        check: crate::check_artifact_set,
    })?;
    let current_sha256 = checked.receipt.content_sha256()?;
    if current_sha256 == expected_sha256 {
        return String::from_utf8(checked.receipt.canonical_json()?)
            .map_err(|error| invalid_receipt(format!("recovered receipt is not UTF-8: {error}")));
    }
    Err(ReceiptError::ReceiptHashMismatch {
        expected: expected_sha256.to_owned(),
        actual: current_sha256,
    })
}

fn has_errors(diagnostics: &[Diagnostic]) -> bool {
    diagnostics
        .iter()
        .any(|d| d.severity == DiagnosticSeverity::Error)
}

pub(crate) fn hash_serde_json(value: &serde_json::Value) -> Result<String, CanonicalJsonError> {
    Ok(RECEIPT_HASH_PROFILE.hash_canonical_bytes(&norn_canonical::canonical_json_of(value)?))
}

impl ArtifactRef {
    #[doc = " Compute the Norn1 reference of one artifact envelope."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Fails if serialization or canonical hashing fails."]
    pub fn of(artifact: &ArtifactEnvelope) -> Result<Self, ReceiptError> {
        let value =
            serde_json::to_value(artifact).map_err(|error| ReceiptError::Unserializable {
                artifact_id: artifact.artifact_id.clone(),
                detail: error.to_string(),
            })?;
        Ok(Self {
            artifact_id: artifact.artifact_id.clone(),
            version: artifact.version.clone(),
            sha256: hash_serde_json(&value)?,
        })
    }

    fn to_canonical_value(&self) -> JsonValue {
        object([
            ("artifactId", string(&self.artifact_id)),
            ("version", string(&self.version)),
            ("sha256", string(&self.sha256)),
        ])
    }
}

impl ArtifactSetRef {
    #[doc = " Compute the reference of a candidate set checked against `base`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Fails if an envelope cannot be serialized or hashed."]
    pub fn of(
        artifacts: &[ArtifactEnvelope],
        base: &[ArtifactEnvelope],
    ) -> Result<Self, ReceiptError> {
        let refs = |envelopes: &[ArtifactEnvelope]| -> Result<Vec<ArtifactRef>, ReceiptError> {
            let mut out = envelopes
                .iter()
                .map(ArtifactRef::of)
                .collect::<Result<Vec<_>, _>>()?;
            out.sort();
            Ok(out)
        };
        let (artifacts, base) = (refs(artifacts)?, refs(base)?);
        let members = object([
            ("artifacts", refs_value(&artifacts)),
            ("base", refs_value(&base)),
        ]);
        let sha256 =
            RECEIPT_HASH_PROFILE.hash_canonical_bytes(&norn_canonical::serialize(&members)?);
        Ok(Self {
            artifacts,
            base,
            sha256,
        })
    }

    #[doc = " Legacy alias of [`Self::of`]."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " As [`Self::of`]."]
    pub fn of_legacy(
        artifacts: &[ArtifactEnvelope],
        base: &[ArtifactEnvelope],
    ) -> Result<Self, ReceiptError> {
        Self::of(artifacts, base)
    }

    fn to_canonical_value(&self) -> JsonValue {
        object([
            ("artifacts", refs_value(&self.artifacts)),
            ("base", refs_value(&self.base)),
            ("sha256", string(&self.sha256)),
        ])
    }
}

fn refs_value(refs: &[ArtifactRef]) -> JsonValue {
    JsonValue::Array(refs.iter().map(ArtifactRef::to_canonical_value).collect())
}

impl DiagnosticsDigest {
    #[doc = " Compute the digest of `diagnostics`, in reported order."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Fails if canonical hashing fails."]
    pub fn of(diagnostics: &[Diagnostic]) -> Result<Self, CanonicalJsonError> {
        let errors = diagnostics
            .iter()
            .filter(|d| d.severity == DiagnosticSeverity::Error)
            .count();
        Ok(Self {
            count: u64::try_from(diagnostics.len()).unwrap_or(u64::MAX),
            errors: u64::try_from(errors).unwrap_or(u64::MAX),
            sha256: hash_serde_json(&diagnostics_to_json(diagnostics))?,
        })
    }

    fn to_canonical_value(&self) -> JsonValue {
        object([
            ("count", number(self.count)),
            ("errors", number(self.errors)),
            ("sha256", string(&self.sha256)),
        ])
    }
}

impl CheckReceipt {
    #[doc = " Serialize the receipt as a Norn1 canonical [`JsonValue`]."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Fails if canonical serialization or parsing fails."]
    pub fn to_canonical_value(&self) -> Result<JsonValue, CanonicalJsonError> {
        let format = RECEIPT_FORMAT;
        let profile = |id: &str, version: u32, sha256: &str| {
            object([
                ("id", string(id)),
                ("version", number(u64::from(version))),
                ("sha256", string(sha256)),
            ])
        };
        let mut members: BTreeMap<String, JsonValue> = [
            ("format", string(format)),
            (
                "checker",
                object([
                    ("name", string(&self.checker)),
                    ("version", string(&self.checker_version)),
                ]),
            ),
            ("artifactSet", self.artifact_set.to_canonical_value()),
            (
                "limitProfile",
                profile(
                    &self.limit_profile.id,
                    self.limit_profile.version,
                    &self.limit_profile.sha256,
                ),
            ),
            ("exprProfile", string(&self.expr_profile)),
            ("identifierProfile", string(&self.identifier_profile)),
            ("diagnostics", self.diagnostics.to_canonical_value()),
            ("admitted", JsonValue::Bool(self.admitted)),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        if let Some(env) = &self.type_env {
            members.insert(
                "typeEnv".to_owned(),
                profile(&env.id, env.version, &env.sha256),
            );
        }
        Ok(JsonValue::Object(members))
    }

    #[doc = " Norn1 canonical JSON bytes of the receipt."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Fails if canonical serialization fails."]
    pub fn canonical_json(&self) -> Result<Vec<u8>, CanonicalJsonError> {
        norn_canonical::serialize(&self.to_canonical_value()?)
    }

    #[doc = " Lowercase hex Norn1 SHA-256 of the receipt."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Fails if canonical serialization fails."]
    pub fn content_sha256(&self) -> Result<String, CanonicalJsonError> {
        Ok(RECEIPT_HASH_PROFILE.hash_canonical_bytes(&self.canonical_json()?))
    }

    #[doc = " Norn1 canonical JSON bytes and lowercase hex SHA-256 computed in a single pass."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Fails if canonical serialization fails."]
    pub fn canonical_json_and_sha256(&self) -> Result<(Vec<u8>, String), CanonicalJsonError> {
        let bytes = self.canonical_json()?;
        let sha256 = RECEIPT_HASH_PROFILE.hash_canonical_bytes(&bytes);
        Ok((bytes, sha256))
    }
}

fn parse_stored_receipt(value: &serde_json::Value) -> Result<StoredReceipt, ReceiptError> {
    let obj = exact_object(
        value,
        "receipt",
        &[
            "format",
            "checker",
            "artifactSet",
            "limitProfile",
            "exprProfile",
            "diagnostics",
            "admitted",
        ],
        &[
            "typeEnv",
            "identifierProfile",
            "flowSourceMap",
            "lawEnrollment",
        ],
    )?;
    let format = req_str(obj, "format", "receipt")?;
    let identifier_profile = obj
        .get("identifierProfile")
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| invalid_receipt("receipt.identifierProfile must be a string"))
        })
        .transpose()?;
    let has_flow_source_map = obj.contains_key("flowSourceMap");
    let law_enrollment = obj.get("lawEnrollment").cloned();
    validate_format(
        &format,
        identifier_profile.as_deref(),
        has_flow_source_map,
        law_enrollment.as_ref(),
    )?;
    let checker = exact_object(
        req_val(obj, "checker", "receipt")?,
        "receipt.checker",
        &["name", "version"],
        &[],
    )?;
    if req_str(checker, "name", "receipt.checker")? != CHECKER_NAME {
        return Err(invalid_receipt(format!(
            "receipt checker name must be {CHECKER_NAME:?}"
        )));
    }
    let diag = exact_object(
        req_val(obj, "diagnostics", "receipt")?,
        "receipt.diagnostics",
        &["count", "errors", "sha256"],
        &[],
    )?;
    let (count, errors) = (
        req_u64(diag, "count", "receipt.diagnostics")?,
        req_u64(diag, "errors", "receipt.diagnostics")?,
    );
    if errors > count {
        return Err(invalid_receipt(
            "receipt diagnostics error count exceeds its total count",
        ));
    }
    let diagnostics_sha256 = req_str(diag, "sha256", "receipt.diagnostics")?;
    require_sha256(&diagnostics_sha256, "diagnostics hash")?;
    Ok(StoredReceipt {
        format,
        checker_version: req_str(checker, "version", "receipt.checker")?,
        expr_profile: req_str(obj, "exprProfile", "receipt")?,
        artifact_set: parse_artifact_set(req_val(obj, "artifactSet", "receipt")?)?,
        limit_profile: parse_profile_ref(
            req_val(obj, "limitProfile", "receipt")?,
            "receipt.limitProfile",
        )?,
        type_env: obj
            .get("typeEnv")
            .map(|v| parse_profile_ref(v, "receipt.typeEnv"))
            .transpose()?,
        diagnostics_errors: errors,
        diagnostics_sha256,
        admitted: req_val(obj, "admitted", "receipt")?
            .as_bool()
            .ok_or_else(|| invalid_receipt("receipt.admitted must be a boolean"))?,
        extensions: StoredReceiptExtensions {
            identifier_profile,
            law_enrollment,
        },
    })
}

fn validate_format(
    format: &str,
    id_prof: Option<&str>,
    has_flow: bool,
    laws: Option<&serde_json::Value>,
) -> Result<(), ReceiptError> {
    if format == LAW_ENROLLMENT_RECEIPT_FORMAT {
        if id_prof.is_none() || laws.is_none_or(|v| v.as_array().is_none_or(Vec::is_empty)) {
            return Err(invalid_receipt(
                "receipt@4 requires identifierProfile and nonempty lawEnrollment",
            ));
        }
    } else if laws.is_some() {
        return Err(invalid_receipt("lawEnrollment requires receipt@4"));
    }
    match format {
        LEGACY_RECEIPT_FORMAT if id_prof.is_some() || has_flow => Err(invalid_receipt(
            "receipt@1 cannot contain identifierProfile or flowSourceMap",
        )),
        RECEIPT_FORMAT if id_prof.is_none() || has_flow => Err(invalid_receipt(
            "receipt@2 requires identifierProfile and must not contain flowSourceMap",
        )),
        FLOW_SOURCE_MAP_RECEIPT_FORMAT if id_prof.is_none() || !has_flow => Err(invalid_receipt(
            "receipt@3 requires identifierProfile and flowSourceMap",
        )),
        _ => Ok(()),
    }
}

fn parse_artifact_set(value: &serde_json::Value) -> Result<ArtifactSetRef, ReceiptError> {
    let obj = exact_object(
        value,
        "receipt.artifactSet",
        &["artifacts", "base", "sha256"],
        &[],
    )?;
    let parse_refs = |field: &str| -> Result<Vec<ArtifactRef>, ReceiptError> {
        let what = format!("receipt.artifactSet.{field}");
        req_val(obj, field, "receipt.artifactSet")?
            .as_array()
            .ok_or_else(|| invalid_receipt(format!("{what} must be an array")))?
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let path = format!("{what}[{i}]");
                let m = exact_object(item, &path, &["artifactId", "version", "sha256"], &[])?;
                let sha256 = req_str(m, "sha256", &path)?;
                require_sha256(&sha256, &format!("{path}.sha256"))?;
                Ok(ArtifactRef {
                    artifact_id: req_str(m, "artifactId", &path)?,
                    version: req_str(m, "version", &path)?,
                    sha256,
                })
            })
            .collect()
    };
    let sha256 = req_str(obj, "sha256", "receipt.artifactSet")?;
    require_sha256(&sha256, "artifact-set hash")?;
    Ok(ArtifactSetRef {
        artifacts: parse_refs("artifacts")?,
        base: parse_refs("base")?,
        sha256,
    })
}

fn parse_profile_ref(
    value: &serde_json::Value,
    what: &str,
) -> Result<StoredProfileRef, ReceiptError> {
    let obj = exact_object(value, what, &["id", "version", "sha256"], &[])?;
    let version = u32::try_from(req_u64(obj, "version", what)?)
        .map_err(|e| invalid_receipt(format!("{what}.version is outside the u32 range: {e}")))?;
    let sha256 = req_str(obj, "sha256", what)?;
    require_sha256(&sha256, &format!("{what}.sha256"))?;
    Ok(StoredProfileRef {
        id: req_str(obj, "id", what)?,
        version,
        sha256,
    })
}

fn exact_object<'a>(
    value: &'a serde_json::Value,
    what: &str,
    required: &[&str],
    optional: &[&str],
) -> Result<&'a serde_json::Map<String, serde_json::Value>, ReceiptError> {
    let obj = value
        .as_object()
        .ok_or_else(|| invalid_receipt(format!("{what} must be an object")))?;
    if let Some(field) = required.iter().find(|f| !obj.contains_key(**f)) {
        return Err(invalid_receipt(format!("{what}.{field} is missing")));
    }
    if let Some(field) = obj
        .keys()
        .find(|f| !required.contains(&f.as_str()) && !optional.contains(&f.as_str()))
    {
        return Err(invalid_receipt(format!("{what}.{field} is unknown")));
    }
    Ok(obj)
}

fn req_val<'a>(
    obj: &'a serde_json::Map<String, serde_json::Value>,
    field: &str,
    what: &str,
) -> Result<&'a serde_json::Value, ReceiptError> {
    obj.get(field)
        .ok_or_else(|| invalid_receipt(format!("{what}.{field} is missing")))
}

fn req_str(
    obj: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    what: &str,
) -> Result<String, ReceiptError> {
    req_val(obj, field, what)?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid_receipt(format!("{what}.{field} must be a string")))
}

fn req_u64(
    obj: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    what: &str,
) -> Result<u64, ReceiptError> {
    req_val(obj, field, what)?
        .as_u64()
        .ok_or_else(|| invalid_receipt(format!("{what}.{field} must be a nonnegative integer")))
}

fn profile_ref_matches(actual: &StoredProfileRef, id: &str, version: u32, sha256: &str) -> bool {
    actual.id == id && actual.version == version && actual.sha256 == sha256
}

fn require_sha256(value: &str, label: &str) -> Result<(), ReceiptError> {
    if value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(())
    } else {
        Err(invalid_receipt(format!(
            "{label} must be 64 lowercase hexadecimal characters"
        )))
    }
}

fn invalid_receipt(detail: impl Into<String>) -> ReceiptError {
    ReceiptError::InvalidStoredReceipt {
        detail: detail.into(),
    }
}

fn string(value: &str) -> JsonValue {
    JsonValue::String(value.to_owned())
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(value.to_string())
}

fn object<const N: usize>(entries: [(&str, JsonValue); N]) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
    )
}
