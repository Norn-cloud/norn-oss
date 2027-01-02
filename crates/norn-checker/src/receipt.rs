use std::collections::{BTreeMap, BTreeSet};

use norn_canonical::{CanonicalJsonError, CanonicalSink as _, HashProfile, JsonValue};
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

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ArtifactRef {
    pub artifact_id: String,
    pub version: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ArtifactSetRef {
    pub artifacts: Vec<ArtifactRef>,
    pub base: Vec<ArtifactRef>,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DiagnosticsDigest {
    pub count: u64,
    pub errors: u64,
    pub sha256: String,
}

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

#[derive(Debug, Clone, PartialEq)]
pub struct CheckedArtifactSet {
    pub diagnostics: Vec<Diagnostic>,
    pub receipt: CheckReceipt,
}

fn may_stay(code: &DiagnosticCode) -> bool {
    let code = code.as_str();
    code == crate::object_types::codes::LINK_PROPERTY_NEEDS_DEFAULT
        || code == crate::v2_ext::codes::LAW_NOT_APPLIED
        || code == crate::v2_ext::codes::REVERSAL_REFUSED
        || crate::v2_ext::codes::MARKED_PARTS.contains(&code)
        || crate::v2_ext::codes::INTERFACE_NOT_MET.contains(&code)
}

impl CheckedArtifactSet {
    #[must_use]
    pub fn may_be_installed(&self, untouched: impl Fn(&str) -> bool) -> bool {
        self.diagnostics.iter().any(|found| {
            found.severity == DiagnosticSeverity::Error
                && may_stay(&found.code)
                && found.artifact_id.as_deref().is_some_and(&untouched)
        })
    }

    pub fn over_installed(
        mut self,
        installed: &[Diagnostic],
        untouched: impl Fn(&str) -> bool,
    ) -> Result<Self, ReceiptError> {
        let mut known: Vec<&Diagnostic> = installed.iter().collect();
        for found in &mut self.diagnostics {
            if may_stay(&found.code)
                && found.artifact_id.as_deref().is_some_and(&untouched)
                && let Some(same) = known.iter().position(|known| **known == *found)
            {
                known.swap_remove(same);
                found.severity = DiagnosticSeverity::Warning;
            }
        }
        self.receipt.admitted = !has_errors(&self.diagnostics);
        self.receipt.diagnostics = DiagnosticsDigest::of(&self.diagnostics)?;
        Ok(self)
    }
}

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

#[derive(Debug, Clone)]
pub struct ReceiptSources {
    artifacts: Vec<ArtifactEnvelope>,
    base: Vec<ArtifactEnvelope>,
    identity: ArtifactSetRef,
    source_spans: BTreeMap<String, crate::SourceSpan>,
}

#[derive(Debug, Default)]
pub struct ReceiptSourceReader {
    artifacts: Vec<ArtifactEnvelope>,
    base: Vec<ArtifactEnvelope>,
    source_spans: BTreeMap<String, crate::SourceSpan>,
}

impl ReceiptSourceReader {
    pub fn push(&mut self, source: &RuntimeValue) -> Result<(), ReceiptError> {
        self.source_spans
            .extend(crate::expression_diagnostics::runtime_source_span(source));
        self.artifacts.push(decode_source(source)?);
        Ok(())
    }

    pub fn push_base(&mut self, source: &RuntimeValue) -> Result<(), ReceiptError> {
        self.base.push(decode_source(source)?);
        Ok(())
    }

    pub fn finish(self) -> Result<ReceiptSources, ReceiptError> {
        ReceiptSources::from_decoded(self.artifacts, self.base, self.source_spans)
    }
}

fn decode_source(source: &RuntimeValue) -> Result<ArtifactEnvelope, ReceiptError> {
    norn_ir::runtime::decode(source).map_err(|error| invalid_receipt(format!("{error:?}")))
}

impl ReceiptSources {
    pub fn new(artifacts: &[RuntimeValue], base: &[RuntimeValue]) -> Result<Self, ReceiptError> {
        let mut reader = ReceiptSourceReader::default();
        for source in artifacts {
            reader.push(source)?;
        }
        for source in base {
            reader.push_base(source)?;
        }
        reader.finish()
    }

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

pub fn admission_receipt_sha256(stored: &str) -> Result<String, ReceiptError> {
    let canonical = RECEIPT_HASH_PROFILE.canonicalize_json(stored.as_bytes())?;
    if canonical.as_slice() != stored.as_bytes() {
        return Err(invalid_receipt(
            "receipt body must be stored as Norn1 canonical JSON",
        ));
    }
    Ok(RECEIPT_HASH_PROFILE.hash_canonical_bytes(&canonical))
}

pub fn verify_admission_receipt(
    stored: &str,
    expected_sha256: &str,
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    limits: &ResourceLimitProfile,
) -> Result<(), ReceiptError> {
    verify_receipt(stored, expected_sha256, artifacts, base, limits).map(drop)
}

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

const EMPTY_DIAGNOSTICS_CANONICAL: &str = concat!(
    "{\"checkerVersion\":\"",
    env!("CARGO_PKG_VERSION"),
    "\",\"diagnostics\":[],\"format\":\"norn-checker/diagnostics@1\"}"
);

pub(crate) fn hash_serde_json(value: &serde_json::Value) -> Result<String, CanonicalJsonError> {
    let digest = norn_canonical::digest_of(RECEIPT_HASH_PROFILE, value)?;
    Ok(norn_canonical::hex::encode(&digest))
}

fn write_u64<S: norn_canonical::CanonicalSink>(mut value: u64, sink: &mut S) {
    let mut buf = [0_u8; 20];
    let mut pos = buf.len();
    if value == 0 {
        pos = pos.saturating_sub(1);
        if let Some(slot) = buf.get_mut(pos) {
            *slot = b'0';
        }
    } else {
        while value > 0 {
            let rem = value.checked_rem(10).unwrap_or(0);
            value = value.checked_div(10).unwrap_or(0);
            pos = pos.saturating_sub(1);
            if let Some(slot) = buf.get_mut(pos) {
                *slot = b'0'.saturating_add(u8::try_from(rem).unwrap_or(0));
            }
        }
    }
    if let Some(text) = buf
        .get(pos..)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
    {
        sink.push_str(text);
    }
}

fn write_artifact_refs<S: norn_canonical::CanonicalSink>(refs: &[ArtifactRef], sink: &mut S) {
    sink.push_char('[');
    for (index, item) in refs.iter().enumerate() {
        if index != 0 {
            sink.push_char(',');
        }
        sink.push_str("{\"artifactId\":");
        norn_canonical::write_canonical_str(&item.artifact_id, sink);
        sink.push_str(",\"sha256\":");
        norn_canonical::write_canonical_str(&item.sha256, sink);
        sink.push_str(",\"version\":");
        norn_canonical::write_canonical_str(&item.version, sink);
        sink.push_char('}');
    }
    sink.push_char(']');
}

fn write_profile_ref<S: norn_canonical::CanonicalSink>(
    id: &str,
    version: u32,
    sha256: &str,
    sink: &mut S,
) {
    sink.push_str("{\"id\":");
    norn_canonical::write_canonical_str(id, sink);
    sink.push_str(",\"sha256\":");
    norn_canonical::write_canonical_str(sha256, sink);
    sink.push_str(",\"version\":");
    write_u64(u64::from(version), sink);
    sink.push_char('}');
}

fn write_receipt<S: norn_canonical::CanonicalSink>(receipt: &CheckReceipt, sink: &mut S) {
    sink.push_str("{\"admitted\":");
    sink.push_str(if receipt.admitted { "true" } else { "false" });
    sink.push_str(",\"artifactSet\":{\"artifacts\":");
    write_artifact_refs(&receipt.artifact_set.artifacts, sink);
    sink.push_str(",\"base\":");
    write_artifact_refs(&receipt.artifact_set.base, sink);
    sink.push_str(",\"sha256\":");
    norn_canonical::write_canonical_str(&receipt.artifact_set.sha256, sink);
    sink.push_str("},\"checker\":{\"name\":");
    norn_canonical::write_canonical_str(&receipt.checker, sink);
    sink.push_str(",\"version\":");
    norn_canonical::write_canonical_str(&receipt.checker_version, sink);
    sink.push_str("},\"diagnostics\":{\"count\":");
    write_u64(receipt.diagnostics.count, sink);
    sink.push_str(",\"errors\":");
    write_u64(receipt.diagnostics.errors, sink);
    sink.push_str(",\"sha256\":");
    norn_canonical::write_canonical_str(&receipt.diagnostics.sha256, sink);
    sink.push_str("},\"exprProfile\":");
    norn_canonical::write_canonical_str(&receipt.expr_profile, sink);
    sink.push_str(",\"format\":");
    norn_canonical::write_canonical_str(RECEIPT_FORMAT, sink);
    sink.push_str(",\"identifierProfile\":");
    norn_canonical::write_canonical_str(&receipt.identifier_profile, sink);
    sink.push_str(",\"limitProfile\":");
    write_profile_ref(
        &receipt.limit_profile.id,
        receipt.limit_profile.version,
        &receipt.limit_profile.sha256,
        sink,
    );
    if let Some(env) = &receipt.type_env {
        sink.push_str(",\"typeEnv\":");
        write_profile_ref(&env.id, env.version, &env.sha256, sink);
    }
    sink.push_char('}');
}

impl ArtifactRef {
    pub fn of(artifact: &ArtifactEnvelope) -> Result<Self, ReceiptError> {
        let digest =
            norn_canonical::digest_of(RECEIPT_HASH_PROFILE, artifact).map_err(|error| {
                if let CanonicalJsonError::Serialize { message } = error {
                    ReceiptError::Unserializable {
                        artifact_id: artifact.artifact_id.clone(),
                        detail: message,
                    }
                } else {
                    ReceiptError::Canonical(error)
                }
            })?;
        Ok(Self {
            artifact_id: artifact.artifact_id.clone(),
            version: artifact.version.clone(),
            sha256: norn_canonical::hex::encode(&digest),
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
        let mut sink = norn_canonical::Sha256Sink::new(RECEIPT_HASH_PROFILE.domain_tag());
        sink.push_str("{\"artifacts\":");
        write_artifact_refs(&artifacts, &mut sink);
        sink.push_str(",\"base\":");
        write_artifact_refs(&base, &mut sink);
        sink.push_char('}');
        norn_canonical::counters::bump(norn_canonical::counters::Counter::Hashes);
        let sha256 = norn_canonical::hex::encode(&sink.finish());
        Ok(Self {
            artifacts,
            base,
            sha256,
        })
    }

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
    pub fn of(diagnostics: &[Diagnostic]) -> Result<Self, CanonicalJsonError> {
        if diagnostics.is_empty() {
            return Ok(Self {
                count: 0,
                errors: 0,
                sha256: RECEIPT_HASH_PROFILE
                    .hash_canonical_bytes(EMPTY_DIAGNOSTICS_CANONICAL.as_bytes()),
            });
        }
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

    pub fn canonical_json(&self) -> Result<Vec<u8>, CanonicalJsonError> {
        let mut out = String::with_capacity(512);
        write_receipt(self, &mut out);
        Ok(out.into_bytes())
    }

    pub fn content_sha256(&self) -> Result<String, CanonicalJsonError> {
        let mut sink = norn_canonical::Sha256Sink::new(RECEIPT_HASH_PROFILE.domain_tag());
        write_receipt(self, &mut sink);
        norn_canonical::counters::bump(norn_canonical::counters::Counter::Hashes);
        Ok(norn_canonical::hex::encode(&sink.finish()))
    }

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

#[cfg(test)]
mod tests {
    use super::*;
    use norn_ir::{
        ArtifactKind, ArtifactLifecycle, ArtifactPayload, ArtifactProvenance,
        JsonValue as IrJsonValue, ProvenanceSource, ScopeRef,
    };
    use norn_testkit::hegel::{TestCase, generators as gs};

    fn sample_text(tc: &TestCase) -> String {
        let choices = vec![
            "plain",
            "e\u{0301}",
            "quote\"slash\\",
            "line\nbreak\tctrl\u{0001}",
            "demo.order",
            "1.0.0",
        ];
        tc.draw(gs::sampled_from(choices)).to_owned()
    }

    fn sample_envelope(tc: &TestCase, prefix: &str, index: usize) -> ArtifactEnvelope {
        let mut map = BTreeMap::new();
        map.insert("label".to_owned(), IrJsonValue::String(sample_text(tc)));
        if tc.draw(gs::booleans()) {
            let num = f64::from(tc.draw(crate::ints(-100_i32, 100_i32)));
            map.insert("n".to_owned(), IrJsonValue::Number(num));
        }
        ArtifactEnvelope {
            ir_version: "0.1".to_owned(),
            artifact_id: format!("{prefix}.{index}.{}", sample_text(tc)),
            namespace: "demo".to_owned(),
            name: format!("item_{index}"),
            version: format!("0.{}.0", tc.draw(crate::ints(0_u8, 9_u8))),
            lifecycle: ArtifactLifecycle::Active,
            scope: ScopeRef::default(),
            dependencies: Vec::new(),
            provenance: ArtifactProvenance {
                source: ProvenanceSource::AuthoringSdk,
                source_path: None,
                actor_id: None,
                created_at: None,
            },
            payload: ArtifactPayload::from_kind_object(&ArtifactKind::Entity, map),
        }
    }

    fn sample_receipt(tc: &TestCase, set_ref: ArtifactSetRef) -> CheckReceipt {
        let count_edges = vec![0_u64, 1, 10, 42, u64::MAX];
        let version_edges = vec![0_u32, 1, 7, u32::MAX];
        let count = tc.draw(gs::sampled_from(count_edges));
        let errors = if count == 0 {
            0
        } else {
            tc.draw(crate::ints(0_u64, count.min(10)))
        };
        let type_env = tc.draw(gs::booleans()).then(|| TypeEnvRef {
            id: sample_text(tc),
            version: tc.draw(gs::sampled_from(version_edges.clone())),
            sha256: "a".repeat(64),
        });
        CheckReceipt {
            checker: sample_text(tc),
            checker_version: sample_text(tc),
            artifact_set: set_ref,
            limit_profile: LimitProfileRef {
                id: sample_text(tc),
                version: tc.draw(gs::sampled_from(version_edges)),
                sha256: "b".repeat(64),
            },
            expr_profile: sample_text(tc),
            identifier_profile: sample_text(tc),
            type_env,
            diagnostics: DiagnosticsDigest {
                count,
                errors,
                sha256: "c".repeat(64),
            },
            admitted: tc.draw(gs::booleans()),
        }
    }

    #[test]
    fn streaming_receipt_and_set_ref_match_canonical_value_oracle() {
        crate::hegel(128, |tc| {
            let art_count = usize::from(tc.draw(crate::ints(0_u8, 3_u8)));
            let base_count = usize::from(tc.draw(crate::ints(0_u8, 2_u8)));
            let artifacts: Vec<ArtifactEnvelope> = (0..art_count)
                .map(|i| sample_envelope(&tc, "art", i))
                .collect();
            let base: Vec<ArtifactEnvelope> = (0..base_count)
                .map(|i| sample_envelope(&tc, "base", i))
                .collect();

            for env in artifacts.iter().chain(base.iter()) {
                let got = ArtifactRef::of(env);
                let ref_bytes = serde_json::to_string(env)
                    .ok()
                    .and_then(|text| norn_canonical::canonicalize_json(text).ok());
                let expected = ref_bytes.map(|bytes| ArtifactRef {
                    artifact_id: env.artifact_id.clone(),
                    version: env.version.clone(),
                    sha256: RECEIPT_HASH_PROFILE.hash_canonical_bytes(&bytes),
                });
                assert_eq!(got.ok(), expected);
            }

            let set_ref_res = ArtifactSetRef::of(&artifacts, &base);
            assert!(set_ref_res.is_ok());
            let Ok(set_ref) = set_ref_res else {
                return;
            };
            let set_value = object([
                ("artifacts", refs_value(&set_ref.artifacts)),
                ("base", refs_value(&set_ref.base)),
            ]);
            let expected_set_sha = norn_canonical::serialize(&set_value)
                .ok()
                .map(|bytes| RECEIPT_HASH_PROFILE.hash_canonical_bytes(&bytes));
            assert_eq!(Some(set_ref.sha256.clone()), expected_set_sha);

            let diag_count = usize::from(tc.draw(crate::ints(0_u8, 2_u8)));
            let mut diags = Vec::with_capacity(diag_count);
            for i in 0..diag_count {
                let severity = if tc.draw(gs::booleans()) {
                    DiagnosticSeverity::Error
                } else {
                    DiagnosticSeverity::Warning
                };
                diags.push(Diagnostic {
                    code: DiagnosticCode::new(format!("demo.code.{i}")),
                    severity,
                    artifact_id: Some(sample_text(&tc)),
                    message: sample_text(&tc),
                    remediation: None.into(),
                    span: Some(crate::Span::pointer(format!("/item/{i}"))),
                    witness: None,
                });
            }
            let got_diag = DiagnosticsDigest::of(&diags);
            let ref_diag_bytes =
                norn_canonical::canonical_json_of(&diagnostics_to_json(&diags)).ok();
            let ref_diag_sha =
                ref_diag_bytes.map(|bytes| RECEIPT_HASH_PROFILE.hash_canonical_bytes(&bytes));
            assert_eq!(
                got_diag.as_ref().ok().map(|d| d.sha256.clone()),
                ref_diag_sha
            );

            let receipt = sample_receipt(&tc, set_ref);

            let canonical_res = receipt.to_canonical_value();
            assert!(canonical_res.is_ok());
            let Ok(canonical_value) = canonical_res else {
                return;
            };
            let expected_bytes = norn_canonical::serialize(&canonical_value).ok();
            let expected_sha = expected_bytes
                .as_deref()
                .map(|bytes| RECEIPT_HASH_PROFILE.hash_canonical_bytes(bytes));
            assert_eq!(receipt.canonical_json().ok(), expected_bytes);
            assert_eq!(receipt.content_sha256().ok(), expected_sha);
            assert_eq!(
                receipt.canonical_json_and_sha256().ok(),
                expected_bytes.zip(expected_sha)
            );
        });
    }
}
