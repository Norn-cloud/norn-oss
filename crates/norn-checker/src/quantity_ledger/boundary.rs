//! Machine-checkable boundary between conservation checking and authority commit.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Diagnostic;
#[allow(
    clippy::wildcard_imports,
    reason = "moved verbatim from norn-ir, where every quantity-ledger IR type was in scope"
)]
use norn_ir::quantity_ledger::*;
use sha2::{Digest, Sha256};

use super::diagnostic_codes as c;
use super::{
    CompiledLedgerLeg, CompiledLedgerPack, CompiledLedgerTemplate, LedgerDiagnostics,
    check_ledger_pack_raw, diag, fail, has_str, is_canonical_sha256,
};

/// Evaluates one compiled template with checked `i128` arithmetic.
pub fn evaluate_ledger_template(
    pack: &CompiledLedgerPack,
    template_id: &str,
    inputs: &[LedgerParameterValue],
) -> Result<LedgerTemplateEvaluation, Vec<Diagnostic>> {
    let Some(tpl) = pack.templates.get(template_id) else {
        return Err(vec![diag(
            c::UNKNOWN_TEMPLATE,
            format!("unknown compiled template `{template_id}`"),
            "templateId",
            Some(pack.pack_id.clone()),
        )]);
    };
    let mut d = LedgerDiagnostics::new(Some(pack.pack_id.clone()));
    let values = collect_runtime_inputs(tpl, inputs, &mut d);
    if !d.entries.is_empty() {
        return Err(d.entries);
    }
    let legs = evaluate_compiled_legs(tpl, &values, &mut d);
    if !d.entries.is_empty() {
        return Err(d.entries);
    }
    Ok(LedgerTemplateEvaluation {
        pack_id: pack.pack_id.clone(),
        template_id: tpl.template_id.clone(),
        legs,
    })
}

fn collect_runtime_inputs(
    tpl: &CompiledLedgerTemplate,
    inputs: &[LedgerParameterValue],
    d: &mut LedgerDiagnostics,
) -> BTreeMap<String, i128> {
    let (mut seen, mut values) = (BTreeSet::new(), BTreeMap::new());
    for (idx, inp) in inputs.iter().enumerate() {
        if d.truncated {
            break;
        }
        let path = format!("parameters[{idx}]");
        if !seen.insert(inp.parameter_id.as_str()) {
            fail!(
                d,
                DUPLICATE_INPUT,
                format!("{path}.parameterId"),
                "duplicate runtime parameter `{}`",
                inp.parameter_id
            );
            continue;
        }
        let Some(p) = tpl.parameters.get(&inp.parameter_id) else {
            fail!(
                d,
                UNKNOWN_INPUT,
                format!("{path}.parameterId"),
                "unknown runtime parameter `{}`",
                inp.parameter_id
            );
            continue;
        };
        if inp.scale != p.scale {
            fail!(
                d,
                INPUT_SCALE_MISMATCH,
                format!("{path}.scale"),
                "runtime parameter `{}` has scale {}; expected {}",
                inp.parameter_id,
                inp.scale,
                p.scale
            );
            continue;
        }
        let Some(val) = d.parse_i128(&inp.unscaled, format!("{path}.unscaled")) else {
            continue;
        };
        if val < p.min_unscaled || val > p.max_unscaled {
            fail!(
                d,
                INPUT_OUT_OF_BOUNDS,
                format!("{path}.unscaled"),
                "runtime parameter `{}` value {val} is outside sealed bounds [{}, {}]",
                inp.parameter_id,
                p.min_unscaled,
                p.max_unscaled
            );
            continue;
        }
        values.insert(inp.parameter_id.clone(), val);
    }
    for pid in tpl.parameters.keys() {
        if d.truncated {
            break;
        }
        if !has_str(&seen, pid) {
            fail!(
                d,
                MISSING_INPUT,
                "parameters",
                "missing runtime parameter `{pid}`"
            );
        }
    }
    values
}

fn evaluate_compiled_legs(
    tpl: &CompiledLedgerTemplate,
    values: &BTreeMap<String, i128>,
    d: &mut LedgerDiagnostics,
) -> Vec<EvaluatedLedgerLeg> {
    let mut out = Vec::with_capacity(tpl.legs.len());
    let mut residuals: BTreeMap<(String, String), i128> = BTreeMap::new();
    for (idx, leg) in tpl.legs.iter().enumerate() {
        if d.truncated {
            break;
        }
        let lp = format!("legs[{idx}].amount");
        let mut amount = leg.amount.constant;
        for (pid, coeff) in &leg.amount.coefficients {
            if d.truncated {
                break;
            }
            let Some(&inp) = values.get(pid) else {
                fail!(
                    d,
                    MISSING_INPUT,
                    &lp,
                    "compiled leg requires missing parameter `{pid}`"
                );
                continue;
            };
            let Some(term) = coeff.checked_mul(inp) else {
                fail!(
                    d,
                    EVALUATION_OVERFLOW,
                    &lp,
                    "coefficient multiplication overflowed for parameter `{pid}`"
                );
                continue;
            };
            let Some(next) = amount.checked_add(term) else {
                fail!(
                    d,
                    EVALUATION_OVERFLOW,
                    &lp,
                    "leg `{}` amount overflowed i128",
                    leg.leg_id
                );
                continue;
            };
            amount = next;
        }
        let key = (leg.unit_id.clone(), leg.layer.clone());
        let prev = residuals.get(&key).copied().unwrap_or(0);
        if let Some(sum) = prev.checked_add(amount) {
            residuals.insert(key, sum);
        } else {
            d.err(
                c::EVALUATION_OVERFLOW,
                "runtime balance assertion overflowed i128",
                &lp,
            );
        }
        out.push(EvaluatedLedgerLeg {
            leg_id: leg.leg_id.clone(),
            account_id: leg.account_id.clone(),
            unit_id: leg.unit_id.clone(),
            layer: leg.layer.clone(),
            unit_precision: leg.unit_precision,
            amount_unscaled: amount.to_string(),
        });
    }
    for ((uid, layer), res) in residuals {
        if d.truncated {
            break;
        }
        if res != 0 {
            fail!(
                d,
                RUNTIME_UNBALANCED,
                "legs",
                "runtime residual {res} for unit `{uid}` layer `{layer}`"
            );
        }
    }
    out
}

/// Validates identifiers, exact numeric premises, bounded evaluation, and conservation.
#[must_use]
pub fn validate_ledger_pack(pack: &LedgerPackIr) -> LedgerPackValidation {
    check_ledger_pack_raw(pack).0
}

/// Compiles a valid pack into the normalized representation consumed at runtime.
pub fn compile_ledger_pack(
    pack: &LedgerPackIr,
) -> Result<CompiledLedgerPack, LedgerPackValidation> {
    let (v, compiled, _, _) = check_ledger_pack_raw(pack);
    v.ok.then_some(compiled).ok_or(v)
}

impl CompiledLedgerPack {
    /// Certifies symbolic conservation via the CONS-LINEAR-1 decision core.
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
    pub fn parameter_ids(&self) -> impl Iterator<Item = &str> {
        self.parameters.keys().map(String::as_str)
    }
    #[must_use]
    pub fn parameter_count(&self) -> usize {
        self.parameters.len()
    }
    #[must_use]
    pub fn parameter_scale(&self, parameter_id: &str) -> Option<u8> {
        self.parameters.get(parameter_id).map(|p| p.scale)
    }
}

impl CompiledLedgerLeg {
    #[must_use]
    pub const fn constant_unscaled(&self) -> i128 {
        self.amount.constant
    }
    #[must_use]
    pub const fn coefficients_unscaled(&self) -> &BTreeMap<String, i128> {
        &self.amount.coefficients
    }
}

pub(crate) fn normalize_ledger_pack_for_conservation(
    pack: &LedgerPackIr,
) -> Result<CompiledLedgerPack, LedgerPackValidation> {
    let (v, compiled, _, trunc) = check_ledger_pack_raw(pack);
    let only_bal = !trunc
        && v.diagnostics
            .iter()
            .all(|d| d.code == c::UNBALANCED_CONSTANT || d.code == c::UNBALANCED_COEFFICIENT);
    if only_bal { Ok(compiled) } else { Err(v) }
}

/// Checked pack plus the exact conservation certificates the runtime may rely on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerPackSeal {
    change_bounds: BTreeMap<super::BalanceSlice, super::ChangeBounds>,
    pack_sha256: String,
    ontology_artifact: LedgerOntologyArtifactPin,
    unit_bindings_sha256: String,
    certificates: Vec<ConservationCertificate>,
    compiled: CompiledLedgerPack,
}

impl LedgerPackSeal {
    #[must_use]
    pub const fn change_bounds(&self) -> &BTreeMap<super::BalanceSlice, super::ChangeBounds> {
        &self.change_bounds
    }
    #[must_use]
    pub fn pack_sha256(&self) -> &str {
        self.pack_sha256.as_str()
    }
    #[must_use]
    pub fn certificates(&self) -> &[ConservationCertificate] {
        self.certificates.as_slice()
    }
    #[must_use]
    pub fn pack_id(&self) -> &str {
        self.compiled.pack_id.as_str()
    }
    #[must_use]
    pub fn ontology_artifact(&self) -> &LedgerOntologyArtifactPin {
        &self.ontology_artifact
    }
    #[must_use]
    pub fn unit_bindings_sha256(&self) -> &str {
        self.unit_bindings_sha256.as_str()
    }
    #[must_use]
    pub const fn compiled(&self) -> &CompiledLedgerPack {
        &self.compiled
    }
}

/// Domain-separated SHA-256 identity of the exact ordered pack IR.
#[must_use]
pub fn ledger_pack_sha256(pack: &LedgerPackIr) -> String {
    let mut hash = StableHash::new(b"norn.quantity.ledger-pack.v3");
    match norn_canonical::canonical_json_exact_of(pack) {
        Ok(bytes) => hash.part(b"pack", &bytes),
        Err(_unencodable) => hash.part(b"unencodable", b"pack"),
    }
    hash.finish()
}

/// Domain-separated identity of the ontology pin and ordered pack-local unit bindings.
#[must_use]
pub fn ledger_unit_bindings_sha256(pack: &LedgerPackIr) -> String {
    let mut hash = StableHash::new(b"norn.quantity.unit-bindings.v1");
    hash.ontology_pin(&pack.ontology_artifact);
    for u in &pack.units {
        hash.marker(b"unit-binding");
        hash.texts(&[
            (b"unit-id", &u.unit_id),
            (b"unit-term-id", &u.unit_term_id),
            (b"quantity-kind-term-id", &u.quantity_kind_term_id),
        ]);
    }
    hash.finish()
}

/// Certificate identity from every claim except the identity itself.
#[must_use]
pub fn conservation_certificate_sha256(cert: &ConservationCertificate) -> String {
    let mut hash = StableHash::new(b"norn.quantity.conservation-certificate.v2");
    hash.texts(&[
        (b"certificate-version", &cert.certificate_version),
        (b"ir-version", &cert.ir_version),
        (b"checker-version", &cert.checker_version),
        (b"pack-id", &cert.pack_id),
        (b"pack-sha256", &cert.pack_sha256),
    ]);
    hash.ontology_pin(&cert.ontology_artifact);
    hash.texts(&[
        (b"template-id", &cert.template_id),
        (b"unit-id", &cert.unit_id),
        (b"unit-term-id", &cert.unit_term_id),
        (b"quantity-kind-term-id", &cert.quantity_kind_term_id),
        (b"layer-id", &cert.layer),
    ]);
    hash.byte(b"unit-precision", cert.unit_precision);
    hash.text(b"constant-residual", &cert.constant_residual_unscaled);
    hash.marker(b"parameter-residuals-start");
    for (pid, res) in &cert.parameter_residuals_unscaled {
        hash.marker(b"parameter-residual");
        hash.texts(&[(b"parameter-id", pid), (b"residual", res)]);
    }
    hash.marker(b"parameter-residuals-end");
    hash.finish()
}

/// Validates and compiles a pack into a seal accepted by the posting boundary.
pub fn seal_ledger_pack(pack: &LedgerPackIr) -> Result<LedgerPackSeal, LedgerPackValidation> {
    let (v, compiled, pack_sha256, _) = check_ledger_pack_raw(pack);
    if !v.ok {
        return Err(v);
    }
    Ok(LedgerPackSeal {
        change_bounds: super::change_bounds::analyze(&compiled),
        pack_sha256,
        ontology_artifact: pack.ontology_artifact.clone(),
        unit_bindings_sha256: ledger_unit_bindings_sha256(pack),
        certificates: v.certificates,
        compiled,
    })
}

/// Replays the checker and verifies that one certificate belongs to `pack`.
pub fn verify_conservation_certificate(
    pack: &LedgerPackIr,
    cert: &ConservationCertificate,
) -> Result<(), Vec<Diagnostic>> {
    let aid = Some(pack.pack_id.clone());
    let (v, _, sha, _) = check_ledger_pack_raw(pack);
    let mut diags = Vec::new();
    for (bad, code, msg, path) in [
        (
            cert.certificate_version != CONSERVATION_CERTIFICATE_VERSION
                || cert.ir_version != pack.ir_version
                || cert.checker_version != LEDGER_PACK_CHECKER_VERSION,
            c::CERTIFICATE_VERSION_MISMATCH,
            "certificate, IR, or checker version does not match the active checker",
            "certificate",
        ),
        (
            cert.pack_id != pack.pack_id || cert.pack_sha256 != sha,
            c::CERTIFICATE_PACK_MISMATCH,
            "certificate is not bound to the exact supplied ledger pack",
            "certificate.packSha256",
        ),
        (
            cert.certificate_sha256 != conservation_certificate_sha256(cert),
            c::CERTIFICATE_HASH_MISMATCH,
            "certificate identity does not match its claims",
            "certificate.certificateSha256",
        ),
    ] {
        if bad {
            diags.push(diag(code, msg, path, aid.clone()));
        }
    }
    if !v.ok {
        diags.extend(v.diagnostics);
    } else if !v.certificates.iter().any(|x| x == cert) {
        diags.push(diag(
            c::CERTIFICATE_CLAIM_MISMATCH,
            "certificate claims are not in the deterministic checker result",
            "certificate",
            aid,
        ));
    }
    if diags.is_empty() { Ok(()) } else { Err(diags) }
}

/// Checks proof references and exact runtime inputs, emitting a posting commitment.
pub fn prepare_quantity_posting(
    seal: &LedgerPackSeal,
    intent: &QuantityPostingIntent,
) -> Result<QuantityPostingCommitment, Vec<Diagnostic>> {
    let aid = Some(seal.pack_id().to_string());
    validate_posting_intent_header(seal, intent, aid.as_deref())?;
    let eval = evaluate_ledger_template(&seal.compiled, &intent.template_id, &intent.parameters)?;
    let mut certs: Vec<_> = seal
        .certificates
        .iter()
        .filter(|x| x.template_id == intent.template_id)
        .collect();
    certs.sort_by(|l, r| {
        (l.unit_id.as_str(), l.layer.as_str()).cmp(&(r.unit_id.as_str(), r.layer.as_str()))
    });
    let cp: BTreeSet<_> = certs
        .iter()
        .map(|x| (x.unit_id.as_str(), x.layer.as_str(), x.unit_precision))
        .collect();
    let ep: BTreeSet<_> = eval
        .legs
        .iter()
        .map(|l| (l.unit_id.as_str(), l.layer.as_str(), l.unit_precision))
        .collect();
    if cp != ep
        || certs
            .iter()
            .any(|x| x.certificate_sha256 != conservation_certificate_sha256(x))
    {
        return Err(vec![diag(
            c::CERTIFICATE_COVERAGE_MISMATCH,
            "certificate set does not exactly cover the evaluated unit/layer partitions",
            "certificateSha256s",
            aid,
        )]);
    }
    let cert_shas: Vec<String> = certs
        .into_iter()
        .map(|x| x.certificate_sha256.clone())
        .collect();
    let param_sha = parameter_sha256(&intent.parameters);
    let eval_sha = evaluation_sha256(&eval);
    let input_sha = posting_input_sha256(intent, seal, &cert_shas, &param_sha, &eval_sha);
    let mut outbox = StableHash::new(b"norn.quantity.outbox-message.v1");
    outbox.texts(&[
        (b"scope-key", &intent.scope_key),
        (b"transition-id", &intent.transition_id),
        (b"posting-input-sha256", &input_sha),
    ]);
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
        certificate_sha256s: cert_shas,
        parameter_sha256: param_sha,
        evaluation_sha256: eval_sha,
        posting_input_sha256: input_sha,
        outbox_message_id: outbox.finish(),
        legs: eval.legs,
    })
}

fn validate_posting_intent_header(
    seal: &LedgerPackSeal,
    intent: &QuantityPostingIntent,
    aid: Option<&str>,
) -> Result<(), Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let mut err = |code: &str, msg: String, path: &str| {
        diags.push(diag(code, msg, path, aid.map(str::to_owned)));
    };
    if intent.contract_version != QUANTITY_POSTING_CONTRACT_VERSION {
        err(
            c::POSTING_CONTRACT_VERSION_MISMATCH,
            format!(
                "unsupported posting contract version `{}`; expected `{QUANTITY_POSTING_CONTRACT_VERSION}`",
                intent.contract_version
            ),
            "contractVersion",
        );
    }
    for (path, val) in [
        ("scopeKey", intent.scope_key.as_str()),
        ("transitionId", intent.transition_id.as_str()),
        ("idempotencyKey", intent.idempotency_key.as_str()),
        ("templateId", intent.template_id.as_str()),
    ] {
        if val.is_empty() || val.trim() != val {
            err(
                c::POSTING_IDENTITY_EMPTY,
                format!("{path} must be non-empty and contain no surrounding whitespace"),
                path,
            );
        }
    }
    if intent.pack_id != seal.pack_id()
        || intent.pack_sha256 != seal.pack_sha256()
        || intent.checker_version != LEDGER_PACK_CHECKER_VERSION
    {
        err(
            c::POSTING_REFERENCE_MISMATCH,
            "posting references do not match the installed pack seal and checker".to_string(),
            "packSha256",
        );
    }
    if diags.is_empty() { Ok(()) } else { Err(diags) }
}

/// Classifies a retry without performing any mutation.
pub fn classify_quantity_replay(
    commitment: &QuantityPostingCommitment,
    existing: Option<&QuantityIdempotencyRecord>,
) -> Result<QuantityReplayDecision, Vec<Diagnostic>> {
    let Some(ex) = existing else {
        return Ok(QuantityReplayDecision::New);
    };
    if ex.scope_key != commitment.scope_key || ex.idempotency_key != commitment.idempotency_key {
        return Err(vec![diag(
            c::IDEMPOTENCY_RECORD_MISMATCH,
            "idempotency lookup returned a record from another scope or key",
            "idempotencyResult",
            Some(commitment.pack_id.clone()),
        )]);
    }
    if ex.posting_input_sha256 != commitment.posting_input_sha256 {
        return Ok(QuantityReplayDecision::Conflict);
    }
    if !is_canonical_sha256(&ex.stable_result_sha256) {
        return Err(vec![diag(
            c::IDEMPOTENCY_RECORD_MISMATCH,
            "matching idempotency record has no canonical stable-result SHA-256 identity",
            "idempotencyResult.stableResultSha256",
            Some(commitment.pack_id.clone()),
        )]);
    }
    Ok(QuantityReplayDecision::Replay {
        stable_result_sha256: ex.stable_result_sha256.clone(),
    })
}

/// Accepts only a clean pre-state or a complete matching post-state.
pub fn verify_quantity_commit_observation(
    commitment: &QuantityPostingCommitment,
    obs: &QuantityAuthorityCommitObservation,
) -> Result<QuantityCommitStatus, Vec<Diagnostic>> {
    let hashes = [
        (
            "quantityTransactionInputSha256",
            obs.quantity_transaction_input_sha256.as_deref(),
        ),
        ("entriesInputSha256", obs.entries_input_sha256.as_deref()),
        (
            "balanceHeadsInputSha256",
            obs.balance_heads_input_sha256.as_deref(),
        ),
        (
            "balanceHistoryInputSha256",
            obs.balance_history_input_sha256.as_deref(),
        ),
        (
            "entityEventsInputSha256",
            obs.entity_events_input_sha256.as_deref(),
        ),
        (
            "businessEffectInputSha256",
            obs.business_effect_input_sha256.as_deref(),
        ),
        (
            "canonicalEventInputSha256",
            obs.canonical_event_input_sha256.as_deref(),
        ),
        (
            "checkpointInputSha256",
            obs.checkpoint_input_sha256.as_deref(),
        ),
    ];
    if hashes.iter().all(|(_, v)| v.is_none())
        && obs.owner_version.is_none()
        && obs.idempotency_result.is_none()
        && obs.outbox.is_none()
    {
        return Ok(QuantityCommitStatus::NotCommitted);
    }
    let mut diags = Vec::new();
    for (path, observed) in hashes {
        match observed {
            Some(v) if v == commitment.posting_input_sha256 => {}
            Some(_) => diags.push(diag(
                c::COMMIT_EVIDENCE_MISMATCH,
                format!("{path} does not match the posting input identity"),
                path,
                Some(commitment.pack_id.clone()),
            )),
            None => diags.push(diag(
                c::PARTIAL_COMMIT_EVIDENCE,
                format!("committed observation is missing {path}"),
                path,
                Some(commitment.pack_id.clone()),
            )),
        }
    }
    let stable = verify_commit_records(commitment, obs, &mut diags);
    if !diags.is_empty() {
        return Err(diags);
    }
    stable
        .map(|stable_result_sha256| QuantityCommitStatus::Committed {
            stable_result_sha256,
        })
        .ok_or_else(|| {
            vec![diag(
                c::PARTIAL_COMMIT_EVIDENCE,
                "committed observation has no stable result",
                "idempotencyResult",
                Some(commitment.pack_id.clone()),
            )]
        })
}

fn verify_commit_records(
    commitment: &QuantityPostingCommitment,
    obs: &QuantityAuthorityCommitObservation,
    diags: &mut Vec<Diagnostic>,
) -> Option<String> {
    let mut err = |code: &str, msg: String, path: &str| {
        diags.push(diag(code, msg, path, Some(commitment.pack_id.clone())));
    };
    match commitment.expected_owner_version.checked_add(1) {
        Some(exp) if obs.owner_version == Some(exp) => {}
        Some(exp) => err(
            if obs.owner_version.is_some() {
                c::COMMIT_EVIDENCE_MISMATCH
            } else {
                c::PARTIAL_COMMIT_EVIDENCE
            },
            format!("owner version must be present and equal {exp}"),
            "ownerVersion",
        ),
        None => err(
            c::OWNER_VERSION_OVERFLOW,
            "expected owner version cannot advance without overflow".to_string(),
            "expectedOwnerVersion",
        ),
    }
    let mut stable = None;
    match &obs.idempotency_result {
        Some(r)
            if r.scope_key == commitment.scope_key
                && r.idempotency_key == commitment.idempotency_key
                && r.posting_input_sha256 == commitment.posting_input_sha256
                && is_canonical_sha256(&r.stable_result_sha256) =>
        {
            stable = Some(r.stable_result_sha256.clone());
        }
        Some(_) => err(
            c::IDEMPOTENCY_RECORD_MISMATCH,
            "idempotency result does not match scope, key, input, and stable result obligations"
                .to_string(),
            "idempotencyResult",
        ),
        None => err(
            c::PARTIAL_COMMIT_EVIDENCE,
            "committed observation is missing its idempotency result".to_string(),
            "idempotencyResult",
        ),
    }
    match &obs.outbox {
        Some(r)
            if r.message_id == commitment.outbox_message_id
                && r.transition_id == commitment.transition_id
                && r.posting_input_sha256 == commitment.posting_input_sha256 => {}
        Some(_) => err(
            c::COMMIT_EVIDENCE_MISMATCH,
            "outbox identity, transition, or input hash does not match the posting commitment"
                .to_string(),
            "outbox",
        ),
        None => err(
            c::PARTIAL_COMMIT_EVIDENCE,
            "committed observation is missing its outbox record".to_string(),
            "outbox",
        ),
    }
    stable
}

fn parameter_sha256(params: &[LedgerParameterValue]) -> String {
    let mut sorted: Vec<_> = params.iter().collect();
    sorted.sort_by(|l, r| l.parameter_id.cmp(&r.parameter_id));
    let mut h = StableHash::new(b"norn.quantity.parameters.v1");
    for p in sorted {
        h.marker(b"parameter");
        h.text(b"parameter-id", &p.parameter_id);
        h.byte(b"scale", p.scale);
        h.text(b"unscaled", &p.unscaled);
    }
    h.finish()
}

fn evaluation_sha256(eval: &LedgerTemplateEvaluation) -> String {
    let mut h = StableHash::new(b"norn.quantity.evaluation.v1");
    h.texts(&[
        (b"pack-id", &eval.pack_id),
        (b"template-id", &eval.template_id),
    ]);
    for l in &eval.legs {
        h.marker(b"leg");
        h.texts(&[
            (b"leg-id", &l.leg_id),
            (b"account-id", &l.account_id),
            (b"unit-id", &l.unit_id),
            (b"layer-id", &l.layer),
        ]);
        h.byte(b"unit-precision", l.unit_precision);
        h.text(b"amount-unscaled", &l.amount_unscaled);
    }
    h.finish()
}

fn posting_input_sha256(
    intent: &QuantityPostingIntent,
    seal: &LedgerPackSeal,
    cert_shas: &[String],
    param_sha: &str,
    eval_sha: &str,
) -> String {
    let mut h = StableHash::new(b"norn.quantity.posting-input.v2");
    h.texts(&[
        (b"contract-version", &intent.contract_version),
        (b"scope-key", &intent.scope_key),
        (b"transition-id", &intent.transition_id),
        (b"idempotency-key", &intent.idempotency_key),
    ]);
    h.part(
        b"expected-owner-version",
        &intent.expected_owner_version.to_be_bytes(),
    );
    h.texts(&[
        (b"pack-id", &intent.pack_id),
        (b"pack-sha256", &intent.pack_sha256),
    ]);
    h.ontology_pin(seal.ontology_artifact());
    h.texts(&[
        (b"unit-bindings-sha256", seal.unit_bindings_sha256()),
        (b"checker-version", &intent.checker_version),
        (b"template-id", &intent.template_id),
    ]);
    for sha in cert_shas {
        h.text(b"certificate-sha256", sha);
    }
    h.texts(&[
        (b"parameter-sha256", param_sha),
        (b"evaluation-sha256", eval_sha),
    ]);
    h.finish()
}

struct StableHash(Sha256);

impl StableHash {
    fn new(domain: &[u8]) -> Self {
        let mut h = Self(Sha256::new());
        h.part(b"domain", domain);
        h
    }
    fn marker(&mut self, m: &[u8]) {
        self.part(b"marker", m);
    }
    fn text(&mut self, label: &[u8], val: &str) {
        self.part(label, val.as_bytes());
    }
    fn texts(&mut self, pairs: &[(&[u8], &str)]) {
        for &(l, v) in pairs {
            self.part(l, v.as_bytes());
        }
    }
    fn ontology_pin(&mut self, pin: &LedgerOntologyArtifactPin) {
        self.texts(&[
            (b"ontology-artifact-id", &pin.artifact_id),
            (b"ontology-artifact-version", &pin.artifact_version),
            (b"ontology-artifact-sha256", &pin.artifact_sha256),
        ]);
    }
    fn byte(&mut self, label: &[u8], val: u8) {
        self.part(label, &[val]);
    }
    fn part(&mut self, label: &[u8], val: &[u8]) {
        self.0.update(Sha256::digest(label));
        self.0.update(Sha256::digest(val));
    }
    fn finish(self) -> String {
        format!("{:x}", self.0.finalize())
    }
}
