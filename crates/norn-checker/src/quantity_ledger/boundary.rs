//! Machine-checkable boundary between conservation checking and authority commit.
//!
//! The types in this module bind an exact pack, checker, certificate set, runtime
//! evaluation, transition identity, and required durable records. They do not
//! prove store atomicity: the authority host must persist all required records
//! in one admitted SQLite cell transaction and prove crash/reopen atomicity.

use std::collections::{BTreeMap, BTreeSet};

#[allow(
    clippy::wildcard_imports,
    reason = "moved verbatim from norn-ir, where every quantity-ledger IR type was in scope"
)]
use norn_ir::quantity_ledger::*;
use sha2::{Digest, Sha256};

use super::{
    CompiledLedgerLeg, CompiledLedgerPack, CompiledLedgerTemplate, check_ledger_pack_raw, diag,
    diagnostic_codes, evaluate_ledger_template,
};
use norn_ir::Diagnostic;

/// Validates identifiers, exact numeric premises, bounded evaluation, and
/// symbolic conservation for a ledger pack.
#[must_use]
pub fn validate_ledger_pack(pack: &LedgerPackIr) -> LedgerPackValidation {
    check_ledger_pack_raw(pack).0
}

/// Compiles a valid pack into the one normalized representation consumed at
/// runtime. Invalid packs return deterministic first-N diagnostics and a typed refusal
/// when the count or serialized-byte budget is exhausted.
///
/// # Errors
///
/// Returns the [`LedgerPackValidation`] report containing all collected
/// diagnostics when the pack fails validation.
pub fn compile_ledger_pack(
    pack: &LedgerPackIr,
) -> Result<CompiledLedgerPack, LedgerPackValidation> {
    let (validation, compiled, _truncated) = check_ledger_pack_raw(pack);
    validation.ok.then_some(compiled).ok_or(validation)
}

impl CompiledLedgerPack {
    /// Certifies symbolic conservation for every compiled template in this pack
    /// through the Aeneas-proved CONS-LINEAR-1 decision core.
    ///
    /// Evidence is conditional on the lowering in
    /// [`crate::obligations::conservation::ledger`]; coefficients outside `i64`
    /// fail closed as [`crate::obligations::conservation::Failure::Unknown`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::obligations::conservation::Failure`] if the pack is
    /// malformed, exceeds exact `i64` rational representation, or is unbalanced.
    pub fn certify_conservation(
        &self,
    ) -> Result<
        crate::obligations::conservation::LedgerPackCertification,
        crate::obligations::conservation::Failure,
    > {
        crate::obligations::conservation::certify_ledger_pack(self)
    }
}

impl CompiledLedgerTemplate {
    /// Declared parameter identifiers in canonical sorted order.
    pub fn parameter_ids(&self) -> impl Iterator<Item = &str> {
        self.parameters.keys().map(String::as_str)
    }

    /// Number of declared template parameters.
    #[must_use]
    pub fn parameter_count(&self) -> usize {
        self.parameters.len()
    }

    /// Declared decimal scale of `parameter_id`, if present on this template.
    #[must_use]
    pub fn parameter_scale(&self, parameter_id: &str) -> Option<u8> {
        self.parameters
            .get(parameter_id)
            .map(|parameter| parameter.scale)
    }
}

impl CompiledLedgerLeg {
    /// Exact constant term normalized to `unit_precision`.
    #[must_use]
    pub const fn constant_unscaled(&self) -> i128 {
        self.amount.constant
    }

    /// Exact parameter coefficients normalized to `unit_precision`, keyed by parameter id.
    #[must_use]
    pub const fn coefficients_unscaled(&self) -> &BTreeMap<String, i128> {
        &self.amount.coefficients
    }
}

/// Normalizes a structurally valid ledger pack without rejecting unbalanced
/// constant or coefficient residuals, so CONS-LINEAR-1 can check conservation
/// directly through its Aeneas-proved decision core and surface algebraic
/// counterexamples.
///
/// # Errors
///
/// Returns the [`LedgerPackValidation`] report if any structural, scale,
/// identifier, bound, or `i128` overflow check failed, or if diagnostics were
/// truncated.
pub(crate) fn normalize_ledger_pack_for_conservation(
    pack: &LedgerPackIr,
) -> Result<CompiledLedgerPack, LedgerPackValidation> {
    let (validation, compiled, truncated) = check_ledger_pack_raw(pack);
    let only_balance_findings = !truncated
        && validation.diagnostics.iter().all(|diagnostic| {
            diagnostic.code == diagnostic_codes::UNBALANCED_CONSTANT
                || diagnostic.code == diagnostic_codes::UNBALANCED_COEFFICIENT
        });
    if only_balance_findings {
        Ok(compiled)
    } else {
        Err(validation)
    }
}

/// A checked pack plus the exact certificates the runtime may rely on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerPackSeal {
    change_bounds: std::collections::BTreeMap<super::BalanceSlice, super::ChangeBounds>,
    pack_sha256: String,
    ontology_artifact: LedgerOntologyArtifactPin,
    unit_bindings_sha256: String,
    certificates: Vec<ConservationCertificate>,
    compiled: CompiledLedgerPack,
}

impl LedgerPackSeal {
    /// Inductive directional bounds on cumulative changes at each account, unit and layer.
    #[must_use]
    pub const fn change_bounds(
        &self,
    ) -> &std::collections::BTreeMap<super::BalanceSlice, super::ChangeBounds> {
        &self.change_bounds
    }

    /// Canonical SHA-256 identity of the exact ordered pack IR.
    #[must_use]
    pub fn pack_sha256(&self) -> &str {
        self.pack_sha256.as_str()
    }

    /// Checker-generated certificates for all admitted template partitions.
    #[must_use]
    pub fn certificates(&self) -> &[ConservationCertificate] {
        self.certificates.as_slice()
    }

    /// Pack identifier bound into this seal.
    #[must_use]
    pub fn pack_id(&self) -> &str {
        self.compiled.pack_id.as_str()
    }

    /// Exact ontology artifact identity bound by this seal.
    #[must_use]
    pub fn ontology_artifact(&self) -> &LedgerOntologyArtifactPin {
        &self.ontology_artifact
    }

    /// Digest of the exact ordered unit-term and quantity-kind bindings.
    #[must_use]
    pub fn unit_bindings_sha256(&self) -> &str {
        self.unit_bindings_sha256.as_str()
    }

    /// Compiled normalized ledger pack bound by this seal.
    #[must_use]
    pub const fn compiled(&self) -> &CompiledLedgerPack {
        &self.compiled
    }
}

/// Computes the domain-separated SHA-256 identity of the exact ordered pack.
///
/// The preimage is the whole pack's exact canonical encoding (P6): sorted
/// keys, strings verbatim, vector order significant. Every field is bound,
/// including ones added later, with no hand-maintained list to fall behind
/// (v2 listed fields and omitted `funding`).
#[must_use]
pub fn ledger_pack_sha256(pack: &LedgerPackIr) -> String {
    let mut hash = StableHash::new(b"norn.quantity.ledger-pack.v3");
    hash.whole(b"pack", pack);
    hash.finish()
}

/// Computes the domain-separated identity of the exact ontology pin and the
/// ordered pack-local unit-to-term bindings. It contains no conversion data.
#[must_use]
pub fn ledger_unit_bindings_sha256(pack: &LedgerPackIr) -> String {
    let mut hash = StableHash::new(b"norn.quantity.unit-bindings.v1");
    hash.text(
        b"ontology-artifact-id",
        pack.ontology_artifact.artifact_id.as_str(),
    );
    hash.text(
        b"ontology-artifact-version",
        pack.ontology_artifact.artifact_version.as_str(),
    );
    hash.text(
        b"ontology-artifact-sha256",
        pack.ontology_artifact.artifact_sha256.as_str(),
    );
    for unit in &pack.units {
        hash.marker(b"unit-binding");
        hash.text(b"unit-id", unit.unit_id.as_str());
        hash.text(b"unit-term-id", unit.unit_term_id.as_str());
        hash.text(
            b"quantity-kind-term-id",
            unit.quantity_kind_term_id.as_str(),
        );
    }
    hash.finish()
}

/// Computes the certificate identity from every claim except the identity itself.
#[must_use]
pub fn conservation_certificate_sha256(certificate: &ConservationCertificate) -> String {
    let mut hash = StableHash::new(b"norn.quantity.conservation-certificate.v2");
    hash.text(
        b"certificate-version",
        certificate.certificate_version.as_str(),
    );
    hash.text(b"ir-version", certificate.ir_version.as_str());
    hash.text(b"checker-version", certificate.checker_version.as_str());
    hash.text(b"pack-id", certificate.pack_id.as_str());
    hash.text(b"pack-sha256", certificate.pack_sha256.as_str());
    hash.text(
        b"ontology-artifact-id",
        certificate.ontology_artifact.artifact_id.as_str(),
    );
    hash.text(
        b"ontology-artifact-version",
        certificate.ontology_artifact.artifact_version.as_str(),
    );
    hash.text(
        b"ontology-artifact-sha256",
        certificate.ontology_artifact.artifact_sha256.as_str(),
    );
    hash.text(b"template-id", certificate.template_id.as_str());
    hash.text(b"unit-id", certificate.unit_id.as_str());
    hash.text(b"unit-term-id", certificate.unit_term_id.as_str());
    hash.text(
        b"quantity-kind-term-id",
        certificate.quantity_kind_term_id.as_str(),
    );
    hash.text(b"layer-id", certificate.layer.as_str());
    hash.byte(b"unit-precision", certificate.unit_precision);
    hash.text(
        b"constant-residual",
        certificate.constant_residual_unscaled.as_str(),
    );
    hash.marker(b"parameter-residuals-start");
    for (parameter_id, residual) in &certificate.parameter_residuals_unscaled {
        hash.marker(b"parameter-residual");
        hash.text(b"parameter-id", parameter_id.as_str());
        hash.text(b"residual", residual.as_str());
    }
    hash.marker(b"parameter-residuals-end");
    hash.finish()
}

/// Validates and compiles a pack into the only seal accepted by the posting boundary.
///
/// # Errors
///
/// Returns the full [`LedgerPackValidation`] report when the pack fails
/// structural, precision, bound, or conservation validation.
pub fn seal_ledger_pack(pack: &LedgerPackIr) -> Result<LedgerPackSeal, LedgerPackValidation> {
    let (validation, compiled, _truncated) = check_ledger_pack_raw(pack);
    if validation.ok {
        Ok(LedgerPackSeal {
            change_bounds: super::change_bounds::analyze(&compiled),
            pack_sha256: ledger_pack_sha256(pack),
            ontology_artifact: pack.ontology_artifact.clone(),
            unit_bindings_sha256: ledger_unit_bindings_sha256(pack),
            certificates: validation.certificates,
            compiled,
        })
    } else {
        Err(validation)
    }
}

/// Replays the executable checker and verifies that one certificate belongs to
/// this exact pack, checker, IR, template, unit, layer, and precision.
///
/// # Errors
///
/// Returns diagnostics when the certificate version, pack binding, SHA-256
/// digest, or claims disagree with the active checker over `pack`.
pub fn verify_conservation_certificate(
    pack: &LedgerPackIr,
    certificate: &ConservationCertificate,
) -> Result<(), Vec<Diagnostic>> {
    let artifact_id = Some(pack.pack_id.clone());
    let mut diagnostics = Vec::new();
    let expected_pack_sha256 = ledger_pack_sha256(pack);

    if certificate.certificate_version != CONSERVATION_CERTIFICATE_VERSION
        || certificate.ir_version != pack.ir_version
        || certificate.checker_version != LEDGER_PACK_CHECKER_VERSION
    {
        diagnostics.push(diag(
            diagnostic_codes::CERTIFICATE_VERSION_MISMATCH,
            "certificate, IR, or checker version does not match the active checker",
            "certificate",
            artifact_id.clone(),
        ));
    }
    if certificate.pack_id != pack.pack_id || certificate.pack_sha256 != expected_pack_sha256 {
        diagnostics.push(diag(
            diagnostic_codes::CERTIFICATE_PACK_MISMATCH,
            "certificate is not bound to the exact supplied ledger pack",
            "certificate.packSha256",
            artifact_id.clone(),
        ));
    }
    if certificate.certificate_sha256 != conservation_certificate_sha256(certificate) {
        diagnostics.push(diag(
            diagnostic_codes::CERTIFICATE_HASH_MISMATCH,
            "certificate identity does not match its claims",
            "certificate.certificateSha256",
            artifact_id.clone(),
        ));
    }

    let validation = validate_ledger_pack(pack);
    if !validation.ok {
        diagnostics.extend(validation.diagnostics);
    } else if !validation
        .certificates
        .iter()
        .any(|expected| expected == certificate)
    {
        diagnostics.push(diag(
            diagnostic_codes::CERTIFICATE_CLAIM_MISMATCH,
            "certificate claims are not in the deterministic checker result",
            "certificate",
            artifact_id,
        ));
    }

    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}

/// Checks proof references and exact runtime inputs, then emits the only
/// commitment a future CALA posting adapter should accept.
///
/// # Errors
///
/// Returns diagnostics when the posting intent fails header validation,
/// template evaluation fails, or the seal's conservation certificates do not
/// match the evaluated `(unit, layer, precision)` partitions.
pub fn prepare_quantity_posting(
    seal: &LedgerPackSeal,
    intent: &QuantityPostingIntent,
) -> Result<QuantityPostingCommitment, Vec<Diagnostic>> {
    let artifact_id = Some(seal.pack_id().to_string());
    validate_posting_intent_header(seal, intent, artifact_id.as_deref())?;

    let evaluation = evaluate_ledger_template(
        &seal.compiled,
        intent.template_id.as_str(),
        intent.parameters.as_slice(),
    )?;
    let mut certificates = seal
        .certificates
        .iter()
        .filter(|certificate| certificate.template_id == intent.template_id)
        .collect::<Vec<_>>();
    certificates.sort_by(|left, right| {
        (left.unit_id.as_str(), left.layer.as_str())
            .cmp(&(right.unit_id.as_str(), right.layer.as_str()))
    });
    let certificate_partitions = certificates
        .iter()
        .map(|certificate| {
            (
                certificate.unit_id.as_str(),
                certificate.layer.as_str(),
                certificate.unit_precision,
            )
        })
        .collect::<BTreeSet<_>>();
    let evaluation_partitions = evaluation
        .legs
        .iter()
        .map(|leg| (leg.unit_id.as_str(), leg.layer.as_str(), leg.unit_precision))
        .collect::<BTreeSet<_>>();
    if certificate_partitions != evaluation_partitions
        || certificates.iter().any(|certificate| {
            certificate.certificate_sha256 != conservation_certificate_sha256(certificate)
        })
    {
        return Err(vec![diag(
            diagnostic_codes::CERTIFICATE_COVERAGE_MISMATCH,
            "certificate set does not exactly cover the evaluated unit/layer partitions",
            "certificateSha256s",
            artifact_id,
        )]);
    }

    let certificate_sha256s = certificates
        .into_iter()
        .map(|certificate| certificate.certificate_sha256.clone())
        .collect::<Vec<_>>();
    let parameter_sha256 = parameter_sha256(intent.parameters.as_slice());
    let evaluation_sha256 = evaluation_sha256(&evaluation);
    let posting_input_sha256 = posting_input_sha256(
        intent,
        seal.ontology_artifact(),
        seal.unit_bindings_sha256(),
        certificate_sha256s.as_slice(),
        parameter_sha256.as_str(),
        evaluation_sha256.as_str(),
    );
    let outbox_message_id = outbox_message_id(intent, posting_input_sha256.as_str());

    Ok(QuantityPostingCommitment {
        contract_version: QUANTITY_POSTING_CONTRACT_VERSION.to_string(),
        scope_key: intent.scope_key.clone(),
        transition_id: intent.transition_id.clone(),
        idempotency_key: intent.idempotency_key.clone(),
        expected_owner_version: intent.expected_owner_version,
        pack_id: intent.pack_id.clone(),
        pack_sha256: intent.pack_sha256.clone(),
        checker_version: intent.checker_version.clone(),
        template_id: intent.template_id.clone(),
        certificate_sha256s,
        parameter_sha256,
        evaluation_sha256,
        posting_input_sha256,
        outbox_message_id,
        legs: evaluation.legs,
    })
}

fn validate_posting_intent_header(
    seal: &LedgerPackSeal,
    intent: &QuantityPostingIntent,
    artifact_id: Option<&str>,
) -> Result<(), Vec<Diagnostic>> {
    let mut diagnostics = Vec::new();
    if intent.contract_version != QUANTITY_POSTING_CONTRACT_VERSION {
        diagnostics.push(diag(
            diagnostic_codes::POSTING_CONTRACT_VERSION_MISMATCH,
            format!(
                "unsupported posting contract version `{}`; expected `{QUANTITY_POSTING_CONTRACT_VERSION}`",
                intent.contract_version
            ),
            "contractVersion",
            artifact_id.map(str::to_owned),
        ));
    }
    for (path, value) in [
        ("scopeKey", intent.scope_key.as_str()),
        ("transitionId", intent.transition_id.as_str()),
        ("idempotencyKey", intent.idempotency_key.as_str()),
        ("templateId", intent.template_id.as_str()),
    ] {
        if value.is_empty() || value.trim() != value {
            diagnostics.push(diag(
                diagnostic_codes::POSTING_IDENTITY_EMPTY,
                format!("{path} must be non-empty and contain no surrounding whitespace"),
                path,
                artifact_id.map(str::to_owned),
            ));
        }
    }
    if intent.pack_id != seal.pack_id()
        || intent.pack_sha256 != seal.pack_sha256()
        || intent.checker_version != LEDGER_PACK_CHECKER_VERSION
    {
        diagnostics.push(diag(
            diagnostic_codes::POSTING_REFERENCE_MISMATCH,
            "posting references do not match the installed pack seal and checker",
            "packSha256",
            artifact_id.map(str::to_owned),
        ));
    }
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}

/// Classifies a retry without performing any mutation.
///
/// # Errors
///
/// Returns diagnostics when an existing idempotency record belongs to a
/// different scope or key, or lacks a canonical SHA-256 `stableResultSha256`.
pub fn classify_quantity_replay(
    commitment: &QuantityPostingCommitment,
    existing: Option<&QuantityIdempotencyRecord>,
) -> Result<QuantityReplayDecision, Vec<Diagnostic>> {
    let Some(existing) = existing else {
        return Ok(QuantityReplayDecision::New);
    };
    if existing.scope_key != commitment.scope_key
        || existing.idempotency_key != commitment.idempotency_key
    {
        return Err(vec![diag(
            diagnostic_codes::IDEMPOTENCY_RECORD_MISMATCH,
            "idempotency lookup returned a record from another scope or key",
            "idempotencyResult",
            Some(commitment.pack_id.clone()),
        )]);
    }
    if existing.posting_input_sha256 != commitment.posting_input_sha256 {
        return Ok(QuantityReplayDecision::Conflict);
    }
    if !is_sha256(existing.stable_result_sha256.as_str()) {
        return Err(vec![diag(
            diagnostic_codes::IDEMPOTENCY_RECORD_MISMATCH,
            "matching idempotency record has no canonical stable-result SHA-256 identity",
            "idempotencyResult.stableResultSha256",
            Some(commitment.pack_id.clone()),
        )]);
    }
    Ok(QuantityReplayDecision::Replay {
        stable_result_sha256: existing.stable_result_sha256.clone(),
    })
}

/// Accepts only a clean pre-state or a complete matching post-state.
///
/// This checker detects partial or cross-wired evidence after reopen. It does
/// not establish that the store is atomic; crash injection must demonstrate
/// that partial observations are unreachable in the authority host's SQLite adapter.
///
/// # Errors
///
/// Returns diagnostics when the observed post-state is partial, overflows
/// `ownerVersion`, or contains mismatched hashes, idempotency, or outbox
/// records.
pub fn verify_quantity_commit_observation(
    commitment: &QuantityPostingCommitment,
    observation: &QuantityAuthorityCommitObservation,
) -> Result<QuantityCommitStatus, Vec<Diagnostic>> {
    if observation_is_empty(observation) {
        return Ok(QuantityCommitStatus::NotCommitted);
    }

    let artifact_id = Some(commitment.pack_id.clone());
    let mut diagnostics = Vec::new();
    verify_observation_hashes(
        commitment,
        observation,
        artifact_id.as_deref(),
        &mut diagnostics,
    );
    let stable_result_sha256 = verify_observation_owner_and_records(
        commitment,
        observation,
        artifact_id.as_deref(),
        &mut diagnostics,
    );

    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    match stable_result_sha256 {
        Some(stable_result_sha256) => Ok(QuantityCommitStatus::Committed {
            stable_result_sha256,
        }),
        None => Err(vec![diag(
            diagnostic_codes::PARTIAL_COMMIT_EVIDENCE,
            "committed observation has no stable result",
            "idempotencyResult",
            Some(commitment.pack_id.clone()),
        )]),
    }
}

fn verify_observation_hashes(
    commitment: &QuantityPostingCommitment,
    observation: &QuantityAuthorityCommitObservation,
    artifact_id: Option<&str>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for (path, observed) in [
        (
            "quantityTransactionInputSha256",
            observation.quantity_transaction_input_sha256.as_deref(),
        ),
        (
            "entriesInputSha256",
            observation.entries_input_sha256.as_deref(),
        ),
        (
            "balanceHeadsInputSha256",
            observation.balance_heads_input_sha256.as_deref(),
        ),
        (
            "balanceHistoryInputSha256",
            observation.balance_history_input_sha256.as_deref(),
        ),
        (
            "entityEventsInputSha256",
            observation.entity_events_input_sha256.as_deref(),
        ),
        (
            "businessEffectInputSha256",
            observation.business_effect_input_sha256.as_deref(),
        ),
        (
            "canonicalEventInputSha256",
            observation.canonical_event_input_sha256.as_deref(),
        ),
        (
            "checkpointInputSha256",
            observation.checkpoint_input_sha256.as_deref(),
        ),
    ] {
        require_matching_hash(
            path,
            observed,
            commitment.posting_input_sha256.as_str(),
            artifact_id.map(str::to_owned),
            diagnostics,
        );
    }
}

fn verify_observation_owner_and_records(
    commitment: &QuantityPostingCommitment,
    observation: &QuantityAuthorityCommitObservation,
    artifact_id: Option<&str>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<String> {
    match commitment.expected_owner_version.checked_add(1) {
        Some(expected) if observation.owner_version == Some(expected) => {}
        Some(expected) => diagnostics.push(diag(
            if observation.owner_version.is_some() {
                diagnostic_codes::COMMIT_EVIDENCE_MISMATCH
            } else {
                diagnostic_codes::PARTIAL_COMMIT_EVIDENCE
            },
            format!("owner version must be present and equal {expected}"),
            "ownerVersion",
            artifact_id.map(str::to_owned),
        )),
        None => diagnostics.push(diag(
            diagnostic_codes::OWNER_VERSION_OVERFLOW,
            "expected owner version cannot advance without overflow",
            "expectedOwnerVersion",
            artifact_id.map(str::to_owned),
        )),
    }

    let mut stable_result_sha256 = None;
    match &observation.idempotency_result {
        Some(record)
            if record.scope_key == commitment.scope_key
                && record.idempotency_key == commitment.idempotency_key
                && record.posting_input_sha256 == commitment.posting_input_sha256
                && is_sha256(record.stable_result_sha256.as_str()) =>
        {
            stable_result_sha256 = Some(record.stable_result_sha256.clone());
        }
        Some(_) => diagnostics.push(diag(
            diagnostic_codes::IDEMPOTENCY_RECORD_MISMATCH,
            "idempotency result does not match scope, key, input, and stable result obligations",
            "idempotencyResult",
            artifact_id.map(str::to_owned),
        )),
        None => diagnostics.push(diag(
            diagnostic_codes::PARTIAL_COMMIT_EVIDENCE,
            "committed observation is missing its idempotency result",
            "idempotencyResult",
            artifact_id.map(str::to_owned),
        )),
    }

    match &observation.outbox {
        Some(record)
            if record.message_id == commitment.outbox_message_id
                && record.transition_id == commitment.transition_id
                && record.posting_input_sha256 == commitment.posting_input_sha256 => {}
        Some(_) => diagnostics.push(diag(
            diagnostic_codes::COMMIT_EVIDENCE_MISMATCH,
            "outbox identity, transition, or input hash does not match the posting commitment",
            "outbox",
            artifact_id.map(str::to_owned),
        )),
        None => diagnostics.push(diag(
            diagnostic_codes::PARTIAL_COMMIT_EVIDENCE,
            "committed observation is missing its outbox record",
            "outbox",
            artifact_id.map(str::to_owned),
        )),
    }

    stable_result_sha256
}

fn parameter_sha256(parameters: &[LedgerParameterValue]) -> String {
    let mut sorted = parameters.iter().collect::<Vec<_>>();
    sorted.sort_by(|left, right| left.parameter_id.cmp(&right.parameter_id));
    let mut hash = StableHash::new(b"norn.quantity.parameters.v1");
    for parameter in sorted {
        hash.marker(b"parameter");
        hash.text(b"parameter-id", parameter.parameter_id.as_str());
        hash.byte(b"scale", parameter.scale);
        hash.text(b"unscaled", parameter.unscaled.as_str());
    }
    hash.finish()
}

fn evaluation_sha256(evaluation: &LedgerTemplateEvaluation) -> String {
    let mut hash = StableHash::new(b"norn.quantity.evaluation.v1");
    hash.text(b"pack-id", evaluation.pack_id.as_str());
    hash.text(b"template-id", evaluation.template_id.as_str());
    for leg in &evaluation.legs {
        hash.marker(b"leg");
        hash_evaluated_leg(&mut hash, leg);
    }
    hash.finish()
}

fn hash_evaluated_leg(hash: &mut StableHash, leg: &EvaluatedLedgerLeg) {
    hash.text(b"leg-id", leg.leg_id.as_str());
    hash.text(b"account-id", leg.account_id.as_str());
    hash.text(b"unit-id", leg.unit_id.as_str());
    hash.text(b"layer-id", leg.layer.as_str());
    hash.byte(b"unit-precision", leg.unit_precision);
    hash.text(b"amount-unscaled", leg.amount_unscaled.as_str());
}

fn posting_input_sha256(
    intent: &QuantityPostingIntent,
    ontology_artifact: &LedgerOntologyArtifactPin,
    unit_bindings_sha256: &str,
    certificate_sha256s: &[String],
    parameter_sha256: &str,
    evaluation_sha256: &str,
) -> String {
    let mut hash = StableHash::new(b"norn.quantity.posting-input.v2");
    hash.text(b"contract-version", intent.contract_version.as_str());
    hash.text(b"scope-key", intent.scope_key.as_str());
    hash.text(b"transition-id", intent.transition_id.as_str());
    hash.text(b"idempotency-key", intent.idempotency_key.as_str());
    hash.u64(b"expected-owner-version", intent.expected_owner_version);
    hash.text(b"pack-id", intent.pack_id.as_str());
    hash.text(b"pack-sha256", intent.pack_sha256.as_str());
    hash.text(
        b"ontology-artifact-id",
        ontology_artifact.artifact_id.as_str(),
    );
    hash.text(
        b"ontology-artifact-version",
        ontology_artifact.artifact_version.as_str(),
    );
    hash.text(
        b"ontology-artifact-sha256",
        ontology_artifact.artifact_sha256.as_str(),
    );
    hash.text(b"unit-bindings-sha256", unit_bindings_sha256);
    hash.text(b"checker-version", intent.checker_version.as_str());
    hash.text(b"template-id", intent.template_id.as_str());
    for certificate_sha256 in certificate_sha256s {
        hash.text(b"certificate-sha256", certificate_sha256.as_str());
    }
    hash.text(b"parameter-sha256", parameter_sha256);
    hash.text(b"evaluation-sha256", evaluation_sha256);
    hash.finish()
}

fn outbox_message_id(intent: &QuantityPostingIntent, posting_input_sha256: &str) -> String {
    let mut hash = StableHash::new(b"norn.quantity.outbox-message.v1");
    hash.text(b"scope-key", intent.scope_key.as_str());
    hash.text(b"transition-id", intent.transition_id.as_str());
    hash.text(b"posting-input-sha256", posting_input_sha256);
    hash.finish()
}

fn require_matching_hash(
    path: &str,
    observed: Option<&str>,
    expected: &str,
    artifact_id: Option<String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    match observed {
        Some(value) if value == expected => {}
        Some(_) => diagnostics.push(diag(
            diagnostic_codes::COMMIT_EVIDENCE_MISMATCH,
            format!("{path} does not match the posting input identity"),
            path,
            artifact_id,
        )),
        None => diagnostics.push(diag(
            diagnostic_codes::PARTIAL_COMMIT_EVIDENCE,
            format!("committed observation is missing {path}"),
            path,
            artifact_id,
        )),
    }
}

fn observation_is_empty(observation: &QuantityAuthorityCommitObservation) -> bool {
    observation.quantity_transaction_input_sha256.is_none()
        && observation.entries_input_sha256.is_none()
        && observation.balance_heads_input_sha256.is_none()
        && observation.balance_history_input_sha256.is_none()
        && observation.entity_events_input_sha256.is_none()
        && observation.owner_version.is_none()
        && observation.business_effect_input_sha256.is_none()
        && observation.canonical_event_input_sha256.is_none()
        && observation.checkpoint_input_sha256.is_none()
        && observation.idempotency_result.is_none()
        && observation.outbox.is_none()
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

struct StableHash(Sha256);

impl StableHash {
    fn new(domain: &[u8]) -> Self {
        let mut hash = Self(Sha256::new());
        hash.part(b"domain", domain);
        hash
    }

    fn marker(&mut self, marker: &[u8]) {
        self.part(b"marker", marker);
    }

    fn text(&mut self, label: &[u8], value: &str) {
        self.part(label, value.as_bytes());
    }

    fn byte(&mut self, label: &[u8], value: u8) {
        self.part(label, &[value]);
    }

    fn u64(&mut self, label: &[u8], value: u64) {
        self.part(label, &value.to_be_bytes());
    }

    /// Binds the pack's whole exact canonical encoding. A pack is a tree of
    /// strings, small integers and vectors, which always encodes; were one
    /// ever not to, it binds a marker no JSON text equals.
    fn whole(&mut self, label: &[u8], pack: &LedgerPackIr) {
        match norn_canonical::canonical_json_exact_of(pack) {
            Ok(bytes) => self.part(label, &bytes),
            Err(_unencodable) => self.part(b"unencodable", label),
        }
    }

    fn part(&mut self, label: &[u8], value: &[u8]) {
        self.0.update(Sha256::digest(label));
        self.0.update(Sha256::digest(value));
    }

    fn finish(self) -> String {
        format!("{:x}", self.0.finalize())
    }
}
